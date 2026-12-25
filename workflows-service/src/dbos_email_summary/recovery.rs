//! Explicit, receipt-owned `EmailSummary` recovery. No workflow rows are reset or deleted.

use dbos::sysdb::types::{StepRecord, WorkflowFilter, WorkflowState, WorkflowStatus};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use store::email_receipts::summary_recovery as ownership;
use workflows::trigger::{
    email_summary_recovery_child, email_summary_recovery_id, EmailSummaryRecoveryRequest,
};
use workflows::ProviderDelivery;

use super::EmailSummaryError;
use crate::email_summary::EmailSummaryReport;

/// An internal operation selected by the same switch as the `EmailSummary` workflow.
pub const WORKFLOW: &str = "EmailSummaryRecovery";
pub type RecoveryWorkflow = dbos::WorkflowRef<RecoveryInput, RecoveryReport, RecoveryError>;

#[derive(Clone, Serialize, Deserialize)]
pub struct RecoveryInput {
    pub command: EmailSummaryRecoveryRequest,
    pub source_workflow_id: String,
    pub action: Action,
    pub target_workflow_id: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub source_workflow_id: String,
    pub target_workflow_id: String,
    pub action: Action,
}

#[derive(Debug, Clone, thiserror::Error, Serialize, Deserialize)]
pub enum RecoveryError {
    #[error("summary recovery input conflicts with its receipt or durable request")]
    Conflict,
    #[error("summary recovery requires compatible, recorded workflow stages")]
    Stage,
    #[error("summary recovery requires the source application version")]
    Version,
    #[error("another operation or an uncertain delivery requires reconciliation")]
    Admission,
    #[error("summary recovery storage is unavailable")]
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Resume,
    Fork(i32),
    RetryProvider(i32),
    ReconciledDelivery(i32),
}

impl Action {
    fn target(self, source: &str, command: &EmailSummaryRecoveryRequest) -> String {
        match self {
            Self::Resume => source.to_owned(),
            Self::Fork(_) | Self::RetryProvider(_) | Self::ReconciledDelivery(_) => {
                email_summary_recovery_child(command.request.receipt_id, command.operation_id)
            }
        }
    }
    fn delivery_rule(self, actor: Option<&str>) -> ownership::DeliveryRule<'_> {
        match self {
            Self::RetryProvider(_) => ownership::DeliveryRule::RetryFailureNotice(actor),
            Self::ReconciledDelivery(_) => ownership::DeliveryRule::Reconciled,
            Self::Fork(_) | Self::Resume => ownership::DeliveryRule::PreserveConfirmed,
        }
    }
}

fn verified_bound_target(input: &RecoveryInput) -> Result<(), RecoveryError> {
    if input.target_workflow_id
        != input
            .action
            .target(&input.source_workflow_id, &input.command)
        || input.command.from_recovery == Some(input.command.operation_id)
    {
        return Err(RecoveryError::Conflict);
    }
    Ok(())
}

fn target_can_handoff(status: &WorkflowState) -> bool {
    status.is_terminal()
}

fn verify_previous(
    previous: &WorkflowStatus,
    bound: &RecoveryInput,
    owner: uuid::Uuid,
    receipt: uuid::Uuid,
) -> Result<(), RecoveryError> {
    if previous.name.as_deref() != Some(WORKFLOW)
        || !matches!(
            previous.status,
            WorkflowState::Success | WorkflowState::Error | WorkflowState::Cancelled
        )
        || bound.command.operation_id != owner
        || bound.command.request.receipt_id != receipt
    {
        return Err(RecoveryError::Admission);
    }
    verified_bound_target(bound)?;
    if let Some(output) = previous.output.as_deref() {
        let report: RecoveryReport =
            serde_json::from_str(output).map_err(|_| RecoveryError::Conflict)?;
        if report.source_workflow_id != bound.source_workflow_id
            || report.target_workflow_id != bound.target_workflow_id
            || report.action != bound.action
        {
            return Err(RecoveryError::Conflict);
        }
    }
    Ok(())
}

fn decode_recovery_input(record: &WorkflowStatus) -> Result<RecoveryInput, RecoveryError> {
    decode_input(record)
}

fn decode_input<T: serde::de::DeserializeOwned>(
    record: &WorkflowStatus,
) -> Result<T, RecoveryError> {
    let raw = record.input.as_deref().ok_or(RecoveryError::Conflict)?;
    match record.serialization.as_deref() {
        None | Some("rust_serde") => serde_json::from_str(raw).map_err(|_| RecoveryError::Conflict),
        Some("portable_json") => {
            let args: dbos::PortableWorkflowArgs =
                serde_json::from_str(raw).map_err(|_| RecoveryError::Conflict)?;
            if args.positional_args.len() != 1 || !args.named_args.is_empty() {
                return Err(RecoveryError::Conflict);
            }
            serde_json::from_value(args.positional_args[0].clone())
                .map_err(|_| RecoveryError::Conflict)
        }
        Some(_) => Err(RecoveryError::Conflict),
    }
}

fn validate_source(
    record: &WorkflowStatus,
    request: &workflows::EmailSummaryRequest,
    version: &str,
) -> Result<(), RecoveryError> {
    if record.name.as_deref() != Some(super::WORKFLOW) {
        return Err(RecoveryError::Conflict);
    }
    let base = super::workflow_id(request.receipt_id);
    let prefix = format!("{base}:recovery:");
    if record.workflow_id != base
        && record
            .workflow_id
            .strip_prefix(&prefix)
            .is_none_or(|id| uuid::Uuid::parse_str(id).is_err())
    {
        return Err(RecoveryError::Conflict);
    }
    if record.app_version.as_deref() != Some(version) {
        return Err(RecoveryError::Version);
    }
    let stored: workflows::EmailSummaryRequest = decode_input(record)?;
    if serde_json::to_value(stored).map_err(|_| RecoveryError::Conflict)?
        != serde_json::to_value(request).map_err(|_| RecoveryError::Conflict)?
    {
        return Err(RecoveryError::Conflict);
    }
    Ok(())
}

fn action(record: &WorkflowStatus, steps: &[StepRecord]) -> Result<Action, RecoveryError> {
    match record.status {
        WorkflowState::Cancelled | WorkflowState::MaxRecoveryAttemptsExceeded => Ok(Action::Resume),
        WorkflowState::Error => {
            let failed = steps
                .iter()
                .find(|step| step.error.is_some())
                .ok_or(RecoveryError::Stage)?;
            if !matches!(
                failed.step_name.as_str(),
                "load-receipt" | "check-sender" | "summarize-gemini" | "deliver-slack"
            ) {
                return Err(RecoveryError::Stage);
            }
            Ok(Action::Fork(failed.step_id))
        }
        WorkflowState::Success => {
            let provider = steps
                .iter()
                .find(|step| step.step_name == "summarize-gemini")
                .ok_or(RecoveryError::Stage)?;
            let result: ProviderDelivery =
                serde_json::from_str(provider.output.as_deref().ok_or(RecoveryError::Stage)?)
                    .map_err(|_| RecoveryError::Stage)?;
            if matches!(result, ProviderDelivery::Failed { .. }) {
                return Ok(Action::RetryProvider(provider.step_id));
            }
            let delivery = steps
                .iter()
                .find(|step| step.step_name == "deliver-slack")
                .ok_or(RecoveryError::Stage)?;
            let state: String =
                serde_json::from_str(delivery.output.as_deref().ok_or(RecoveryError::Stage)?)
                    .map_err(|_| RecoveryError::Stage)?;
            if matches!(result, ProviderDelivery::Succeeded { .. })
                && matches!(state.as_str(), "unknown" | "sending")
            {
                return Ok(Action::ReconciledDelivery(delivery.step_id));
            }
            if matches!(result, ProviderDelivery::Succeeded { .. })
                && state == store::email_deliveries::FAILED
            {
                Ok(Action::Fork(delivery.step_id))
            } else {
                Err(RecoveryError::Stage)
            }
        }
        _ => Err(RecoveryError::Admission),
    }
}

async fn recorded(id: &str) -> dbos::Result<WorkflowStatus, RecoveryError> {
    dbos::list_workflows(&WorkflowFilter {
        workflow_ids: vec![id],
        load_input: true,
        load_output: true,
        limit: Some(1),
        ..Default::default()
    })
    .await?
    .pop()
    .ok_or(dbos::Error::Application(RecoveryError::Conflict))
}

/// Register the internal controller without capturing its own DBOS instance.
pub fn register(
    dbos: &dbos::DBOS,
    pg: store::postgres::PostgresDb,
    version: String,
) -> dbos::Result<RecoveryWorkflow> {
    dbos.register_workflow(WORKFLOW, move |request: RecoveryInput| {
        let pg = pg.clone();
        let version = version.clone();
        async move { run(pg, version, request).await }
    })
}

async fn verify_previous_target(
    input: &RecoveryInput,
    version: &str,
    owner: uuid::Uuid,
    receipt: uuid::Uuid,
) -> dbos::Result<(), RecoveryError> {
    let previous = recorded(&email_summary_recovery_id(owner)).await?;
    let previous_input = decode_recovery_input(&previous)?;
    verify_previous(&previous, &previous_input, owner, receipt)?;
    let candidate = &previous_input.target_workflow_id;
    let previous_child = dbos::list_workflows(&WorkflowFilter {
        workflow_ids: vec![candidate],
        limit: Some(1),
        ..Default::default()
    })
    .await?
    .pop();
    match previous_child {
        Some(child)
            if target_can_handoff(&child.status)
                && child.workflow_id == input.source_workflow_id =>
        {
            validate_source(&child, &input.command.request, version)?;
            if child.workflow_id != previous_input.source_workflow_id
                && child.forked_from.as_deref() != Some(previous_input.source_workflow_id.as_str())
            {
                return Err(RecoveryError::Conflict.into());
            }
        }
        None if previous.status != WorkflowState::Success
            && !matches!(previous_input.action, Action::Resume)
            && previous_input.source_workflow_id == input.source_workflow_id => {}
        _ => return Err(RecoveryError::Admission.into()),
    }
    Ok(())
}

async fn run(
    pg: store::postgres::PostgresDb,
    version: String,
    input: RecoveryInput,
) -> dbos::Result<RecoveryReport, RecoveryError> {
    let receipt = input.command.request.receipt_id;
    let operation = input.command.operation_id;
    let source = recorded(&input.source_workflow_id).await?;
    validate_source(&source, &input.command.request, &version)?;
    let steps = dbos::list_workflow_steps(&input.source_workflow_id).await?;
    let action = action(&source, &steps)?;
    verified_bound_target(&input)?;
    if action != input.action {
        return Err(RecoveryError::Conflict.into());
    }
    let expected_owner = input.command.from_recovery;
    if let Some(owner) = expected_owner {
        verify_previous_target(&input, &version, owner, receipt).await?;
    }
    if !matches!(action, Action::Resume) {
        let child = email_summary_recovery_child(receipt, operation);
        let existing = dbos::list_workflows(&WorkflowFilter {
            workflow_ids: vec![&child],
            limit: Some(1),
            load_input: false,
            load_output: false,
            ..Default::default()
        })
        .await?;
        if !existing.is_empty() {
            let current = dbos::step("verify-existing-child-owner", || {
                let pg = pg.clone();
                async move {
                    ownership::current_operation(&pg, receipt)
                        .await
                        .map_err(|_| dbos::Error::Application(RecoveryError::Unavailable))
                }
            })
            .await?;
            if current != Some(operation) {
                return Err(RecoveryError::Conflict.into());
            }
        }
    }
    let actor = input.command.after_failed_result.clone();
    let digest = input.command.request.gemini.input_digest.clone();
    let fingerprint =
        crate::dbos_ingress::request_fingerprint(&input).map_err(|_| RecoveryError::Conflict)?;
    dbos::step("claim-receipt-and-delivery", || {
        let pg = pg.clone();
        let actor = actor.clone();
        let digest = digest.clone();
        let fingerprint = fingerprint.clone();
        async move {
            let claim: Option<(String,Vec<u8>)> = sqlx::query_as("SELECT workflow_name,request_fingerprint FROM dbos_workflow_request WHERE workflow_id=$1")
                .bind(email_summary_recovery_id(operation)).fetch_optional(pg.pool()).await.map_err(|_|RecoveryError::Unavailable)?;
            if !claim.is_some_and(|(name,stored)|name==WORKFLOW && stored==fingerprint) {
                return Err(RecoveryError::Conflict.into());
            }
            let result=ownership::claim(&pg,receipt,operation,expected_owner,&digest,action.delivery_rule(actor.as_deref())).await;
            result.map_err(|_| dbos::Error::Application(RecoveryError::Admission))
        }
    })
    .await?;
    let child_id = match action {
        Action::Resume => {
            dbos::resume_workflow::<EmailSummaryReport, EmailSummaryError>(
                &input.source_workflow_id,
            )
            .lift::<RecoveryError>()
            .await?;
            input.source_workflow_id.clone()
        }
        Action::Fork(step) | Action::RetryProvider(step) | Action::ReconciledDelivery(step) => {
            let child = email_summary_recovery_child(receipt, operation);
            let fork = dbos::Fork {
                original_id: &input.source_workflow_id,
                start_step: step,
                forked_id: Some(&child),
            };
            if dbos::fork_workflow_with::<EmailSummaryReport, EmailSummaryError>(
                fork,
                dbos::ForkOptions::default(),
            )
            .lift::<RecoveryError>()
            .await
            .is_err()
            {
                // A commit-before-acknowledgement failure may have created this exact child.
                let existing = recorded(&child).await?;
                validate_source(&existing, &input.command.request, &version)?;
                if existing.forked_from.as_deref() != Some(input.source_workflow_id.as_str()) {
                    return Err(RecoveryError::Conflict.into());
                }
            }
            child
        }
    };
    // The owner remains as the receipt's last operation. Another request can
    // hand it over only after verifying this controller and its actual child terminal.
    Ok(RecoveryReport {
        source_workflow_id: input.source_workflow_id,
        target_workflow_id: child_id,
        action,
    })
}

#[derive(Clone)]
pub struct RecoveryIngress {
    token: Arc<str>,
    dbos: dbos::DBOS,
    pg: store::postgres::PostgresDb,
    workflow: RecoveryWorkflow,
    version: String,
}

impl RecoveryIngress {
    #[must_use]
    pub fn new(
        token: String,
        dbos: dbos::DBOS,
        pg: store::postgres::PostgresDb,
        workflow: RecoveryWorkflow,
        version: String,
    ) -> Self {
        Self {
            token: token.into(),
            dbos,
            pg,
            workflow,
            version,
        }
    }
}

async fn read_record(
    dbos: &dbos::DBOS,
    id: &str,
) -> Result<Option<WorkflowStatus>, axum::http::StatusCode> {
    dbos.list_workflows(&WorkflowFilter {
        workflow_ids: vec![id],
        limit: Some(1),
        load_input: true,
        load_output: true,
        ..Default::default()
    })
    .await
    .map(|mut rows| rows.pop())
    .map_err(|_| axum::http::StatusCode::SERVICE_UNAVAILABLE)
}

fn conflict(_: RecoveryError) -> axum::http::StatusCode {
    axum::http::StatusCode::CONFLICT
}

async fn prepare(
    ingress: &RecoveryIngress,
    command: EmailSummaryRecoveryRequest,
) -> Result<RecoveryInput, axum::http::StatusCode> {
    use axum::http::StatusCode;
    let operation_id = email_summary_recovery_id(command.operation_id);
    if let Some(existing) = read_record(&ingress.dbos, &operation_id).await? {
        if existing.name.as_deref() != Some(WORKFLOW) {
            return Err(StatusCode::CONFLICT);
        }
        let previous = decode_recovery_input(&existing).map_err(conflict)?;
        if serde_json::to_value(&previous.command).map_err(|_| StatusCode::BAD_REQUEST)?
            != serde_json::to_value(&command).map_err(|_| StatusCode::BAD_REQUEST)?
        {
            return Err(StatusCode::CONFLICT);
        }
        return Ok(previous);
    }
    let receipt = command.request.receipt_id;
    if read_record(
        &ingress.dbos,
        &email_summary_recovery_child(receipt, command.operation_id),
    )
    .await?
    .is_some()
    {
        return Err(StatusCode::CONFLICT);
    }
    let owner = ownership::current_operation(&ingress.pg, receipt)
        .await
        .map_err(|_| StatusCode::CONFLICT)?;
    let source_workflow_id = match owner {
        None => {
            if command.from_recovery.is_some() {
                return Err(StatusCode::CONFLICT);
            }
            super::workflow_id(receipt)
        }
        Some(owner) => {
            if command.from_recovery != Some(owner) {
                return Err(StatusCode::CONFLICT);
            }
            let previous = read_record(&ingress.dbos, &email_summary_recovery_id(owner))
                .await?
                .ok_or(StatusCode::CONFLICT)?;
            let previous_input = decode_recovery_input(&previous).map_err(conflict)?;
            verify_previous(&previous, &previous_input, owner, receipt).map_err(conflict)?;
            let candidate = &previous_input.target_workflow_id;
            match read_record(&ingress.dbos, candidate).await? {
                Some(child) => {
                    if !target_can_handoff(&child.status) {
                        return Err(StatusCode::CONFLICT);
                    }
                    let expected_source = &previous_input.source_workflow_id;
                    if child.workflow_id != *expected_source
                        && child.forked_from.as_deref() != Some(expected_source.as_str())
                    {
                        return Err(StatusCode::CONFLICT);
                    }
                    child.workflow_id
                }
                None if previous.status != WorkflowState::Success
                    && !matches!(previous_input.action, Action::Resume) =>
                {
                    previous_input.source_workflow_id
                }
                None => return Err(StatusCode::CONFLICT),
            }
        }
    };
    let source = read_record(&ingress.dbos, &source_workflow_id)
        .await?
        .ok_or(StatusCode::NOT_FOUND)?;
    validate_source(&source, &command.request, &ingress.version).map_err(conflict)?;
    let steps = ingress
        .dbos
        .list_workflow_steps(&source_workflow_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let action = action(&source, &steps).map_err(conflict)?;
    ownership::preflight(
        &ingress.pg,
        receipt,
        &command.request.gemini.input_digest,
        action.delivery_rule(command.after_failed_result.as_deref()),
    )
    .await
    .map_err(|_| StatusCode::CONFLICT)?;
    let target_workflow_id = action.target(&source_workflow_id, &command);
    Ok(RecoveryInput {
        command,
        source_workflow_id,
        action,
        target_workflow_id,
    })
}

pub(crate) fn router(ingress: RecoveryIngress) -> axum::Router {
    axum::Router::new()
        .route(
            "/internal/dbos/email-summary/recover",
            axum::routing::post(start),
        )
        .with_state(ingress)
}

async fn start(
    axum::extract::State(ingress): axum::extract::State<RecoveryIngress>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Result<axum::http::StatusCode, axum::http::StatusCode> {
    use axum::http::StatusCode;
    if !crate::dbos_ingress::authorized(&headers, &ingress.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if body.len() > 16 * 1024 {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let command: EmailSummaryRecoveryRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let input = prepare(&ingress, command).await?;
    let id = email_summary_recovery_id(input.command.operation_id);
    crate::dbos_ingress::claim_summary_recovery_request(&ingress.pg, &ingress.dbos, &id, &input)
        .await?;
    if let Some(existing) = read_record(&ingress.dbos, &id).await? {
        if matches!(
            existing.status,
            WorkflowState::Cancelled | WorkflowState::MaxRecoveryAttemptsExceeded
        ) {
            ingress
                .dbos
                .resume::<RecoveryReport, RecoveryError>(&id)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        }
    }
    ingress
        .workflow
        .start_with(
            input,
            dbos::StartOptions {
                workflow_id: Some(&id),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod decision_tests {
    use super::*;
    use uuid::Uuid;

    const SOURCE_VERSION: &str = "summary-recovery-test";

    fn status(value: serde_json::Value) -> WorkflowStatus {
        serde_json::from_value(value).unwrap()
    }

    fn step(step_id: i32, name: &str, output: Option<&str>, error: Option<&str>) -> StepRecord {
        serde_json::from_value(serde_json::json!({
            "workflow_id": "synthetic",
            "step_id": step_id,
            "step_name": name,
            "output": output,
            "error": error,
        }))
        .unwrap()
    }

    fn synthetic_request(receipt_id: Uuid) -> workflows::EmailSummaryRequest {
        workflows::EmailSummaryRequest {
            receipt_id,
            matter_project_id: None,
            project_id: "synthetic-cloud-project".into(),
            channel_id: "synthetic-channel".into(),
            gemini: workflows::EmailSummaryRunConfig::new(
                workflows::SummaryProvider::Gemini,
                "synthetic-model",
                "synthetic-location",
                "synthetic-prompt",
                "a".repeat(64),
            )
            .unwrap(),
        }
    }

    fn synthetic_command(receipt_id: Uuid) -> EmailSummaryRecoveryRequest {
        EmailSummaryRecoveryRequest {
            operation_id: Uuid::new_v4(),
            from_recovery: None,
            after_failed_result: None,
            request: synthetic_request(receipt_id),
        }
    }

    fn state_of(record: &WorkflowStatus, steps: &[StepRecord]) -> Result<Action, String> {
        action(record, steps).map_err(|error| format!("{error:?}"))
    }

    #[test]
    fn recovery_actions_follow_the_recorded_terminal_state_and_failed_stage() {
        let of = |state: &str| status(serde_json::json!({"workflow_id": "w", "status": state}));
        assert_eq!(state_of(&of("CANCELLED"), &[]), Ok(Action::Resume));
        assert_eq!(
            state_of(&of("MAX_RECOVERY_ATTEMPTS_EXCEEDED"), &[]),
            Ok(Action::Resume)
        );
        assert_eq!(state_of(&of("PENDING"), &[]), Err("Admission".into()));
        let error = of("ERROR");
        assert_eq!(state_of(&error, &[]), Err("Stage".into()));
        assert_eq!(
            state_of(
                &error,
                &[
                    step(0, "load-receipt", Some("null"), None),
                    step(1, "check-sender", None, Some("refused")),
                ],
            ),
            Ok(Action::Fork(1))
        );
        assert_eq!(
            state_of(&error, &[step(3, "unexpected-step", None, Some("boom"))]),
            Err("Stage".into())
        );
    }

    #[test]
    fn a_successful_summary_recovers_only_a_failed_provider_or_uncertain_delivery() {
        let success = status(serde_json::json!({"workflow_id": "w", "status": "SUCCESS"}));
        let succeeded = serde_json::to_string(&ProviderDelivery::Succeeded {
            model: "synthetic-model".into(),
            result: workflows::EmailSummary {
                summary: "A synthetic summary.".into(),
                requested_actions: Vec::new(),
                sender_stated_dates: Vec::new(),
                missing_information: Vec::new(),
            },
        })
        .unwrap();
        let failed = serde_json::to_string(&ProviderDelivery::Failed {
            model: "synthetic-model".into(),
            status: "503".into(),
        })
        .unwrap();
        let skipped = serde_json::to_string(&ProviderDelivery::Skipped {
            reason: "sender".into(),
        })
        .unwrap();
        let provider = |output: &str| step(2, "summarize-gemini", Some(output), None);
        let delivery = |state: &str| step(3, "deliver-slack", Some(state), None);
        assert_eq!(state_of(&success, &[]), Err("Stage".into()));
        assert_eq!(
            state_of(&success, &[step(2, "summarize-gemini", None, None)]),
            Err("Stage".into())
        );
        assert_eq!(
            state_of(&success, &[provider("not json")]),
            Err("Stage".into())
        );
        assert_eq!(
            state_of(&success, &[provider(&failed)]),
            Ok(Action::RetryProvider(2))
        );
        assert_eq!(
            state_of(&success, &[provider(&succeeded)]),
            Err("Stage".into())
        );
        assert_eq!(
            state_of(
                &success,
                &[provider(&succeeded), step(3, "deliver-slack", None, None)]
            ),
            Err("Stage".into())
        );
        assert_eq!(
            state_of(&success, &[provider(&succeeded), delivery("7")]),
            Err("Stage".into())
        );
        for uncertain in ["\"unknown\"", "\"sending\""] {
            assert_eq!(
                state_of(&success, &[provider(&succeeded), delivery(uncertain)]),
                Ok(Action::ReconciledDelivery(3))
            );
        }
        let failed_delivery = format!("\"{}\"", store::email_deliveries::FAILED);
        assert_eq!(
            state_of(
                &success,
                &[provider(&succeeded), delivery(&failed_delivery)]
            ),
            Ok(Action::Fork(3))
        );
        assert_eq!(
            state_of(&success, &[provider(&succeeded), delivery("\"sent\"")]),
            Err("Stage".into())
        );
        assert_eq!(
            state_of(&success, &[provider(&skipped), delivery(&failed_delivery)]),
            Err("Stage".into())
        );
    }

    #[test]
    fn recovery_targets_and_delivery_rules_follow_the_action() {
        let command = synthetic_command(Uuid::new_v4());
        let child = email_summary_recovery_child(command.request.receipt_id, command.operation_id);
        assert_eq!(Action::Resume.target("source", &command), "source");
        for action in [
            Action::Fork(1),
            Action::RetryProvider(2),
            Action::ReconciledDelivery(3),
        ] {
            assert_eq!(action.target("source", &command), child);
        }
        assert!(matches!(
            Action::RetryProvider(1).delivery_rule(Some("operator")),
            ownership::DeliveryRule::RetryFailureNotice(Some("operator"))
        ));
        assert!(matches!(
            Action::ReconciledDelivery(1).delivery_rule(None),
            ownership::DeliveryRule::Reconciled
        ));
        for action in [Action::Resume, Action::Fork(1)] {
            assert!(matches!(
                action.delivery_rule(None),
                ownership::DeliveryRule::PreserveConfirmed
            ));
        }
    }

    #[test]
    fn a_bound_recovery_must_name_its_own_target_and_previous_owner() {
        let receipt = Uuid::new_v4();
        let command = synthetic_command(receipt);
        let bound = RecoveryInput {
            source_workflow_id: "source".into(),
            action: Action::Fork(1),
            target_workflow_id: Action::Fork(1).target("source", &command),
            command: command.clone(),
        };
        assert!(verified_bound_target(&bound).is_ok());
        let mut wrong = bound.clone();
        wrong.target_workflow_id = "elsewhere".into();
        assert!(matches!(
            verified_bound_target(&wrong),
            Err(RecoveryError::Conflict)
        ));
        let mut looping = bound.clone();
        looping.command.from_recovery = Some(looping.command.operation_id);
        assert!(verified_bound_target(&looping).is_err());

        let owner = command.operation_id;
        let report = |target: &str| {
            serde_json::to_string(&RecoveryReport {
                source_workflow_id: "source".into(),
                target_workflow_id: target.into(),
                action: Action::Fork(1),
            })
            .unwrap()
        };
        let previous = |name: &str, state: &str, output: Option<String>| {
            status(serde_json::json!({
                "workflow_id": "previous", "status": state, "name": name, "output": output,
            }))
        };
        let admitted = |record: &WorkflowStatus, owner, receipt| {
            verify_previous(record, &bound, owner, receipt).map_err(|error| error.to_string())
        };
        let target = bound.target_workflow_id.clone();
        assert!(admitted(
            &previous(WORKFLOW, "SUCCESS", Some(report(&target))),
            owner,
            receipt
        )
        .is_ok());
        assert!(admitted(&previous(WORKFLOW, "ERROR", None), owner, receipt).is_ok());
        let admission = RecoveryError::Admission.to_string();
        let conflict = RecoveryError::Conflict.to_string();
        for (record, owner, receipt, expected) in [
            (
                previous("EmailSummary", "SUCCESS", None),
                owner,
                receipt,
                &admission,
            ),
            (
                previous(WORKFLOW, "PENDING", None),
                owner,
                receipt,
                &admission,
            ),
            (
                previous(WORKFLOW, "CANCELLED", None),
                Uuid::new_v4(),
                receipt,
                &admission,
            ),
            (
                previous(WORKFLOW, "CANCELLED", None),
                owner,
                Uuid::new_v4(),
                &admission,
            ),
            (
                previous(WORKFLOW, "SUCCESS", Some("not json".into())),
                owner,
                receipt,
                &conflict,
            ),
            (
                previous(WORKFLOW, "SUCCESS", Some(report("other"))),
                owner,
                receipt,
                &conflict,
            ),
        ] {
            assert_eq!(admitted(&record, owner, receipt).unwrap_err(), *expected);
        }
    }

    #[test]
    fn recorded_inputs_decode_from_either_serialization_and_refuse_the_rest() {
        let receipt = Uuid::new_v4();
        let request = synthetic_request(receipt);
        let raw = serde_json::to_string(&request).unwrap();
        let record = |serialization: Option<&str>, input: Option<String>| {
            status(serde_json::json!({
                "workflow_id": super::super::workflow_id(receipt),
                "status": "ERROR",
                "name": super::super::WORKFLOW,
                "application_version": SOURCE_VERSION,
                "serialization": serialization,
                "input": input,
            }))
        };
        let decoded = |record: &WorkflowStatus| {
            decode_input::<workflows::EmailSummaryRequest>(record).map(|request| request.receipt_id)
        };
        assert_eq!(decoded(&record(None, Some(raw.clone()))).unwrap(), receipt);
        assert_eq!(
            decoded(&record(Some("rust_serde"), Some(raw.clone()))).unwrap(),
            receipt
        );
        let portable = |positional: serde_json::Value, named: serde_json::Value| {
            serde_json::json!({"positionalArgs": positional, "namedArgs": named}).to_string()
        };
        let value = serde_json::to_value(&request).unwrap();
        let portable_one = portable(serde_json::json!([value]), serde_json::json!({}));
        assert_eq!(
            decoded(&record(Some("portable_json"), Some(portable_one.clone()))).unwrap(),
            receipt
        );
        for refused in [
            record(None, None),
            record(None, Some("not json".into())),
            record(Some("pickle"), Some(raw.clone())),
            record(Some("portable_json"), Some("not json".into())),
            record(
                Some("portable_json"),
                Some(portable(
                    serde_json::json!([value, value]),
                    serde_json::json!({}),
                )),
            ),
            record(
                Some("portable_json"),
                Some(portable(
                    serde_json::json!([value]),
                    serde_json::json!({"extra": 1}),
                )),
            ),
            record(
                Some("portable_json"),
                Some(portable(serde_json::json!([1]), serde_json::json!({}))),
            ),
        ] {
            assert!(decoded(&refused).is_err());
        }
        assert!(decode_recovery_input(&record(None, Some(raw.clone()))).is_err());

        assert!(
            validate_source(&record(None, Some(raw.clone())), &request, SOURCE_VERSION).is_ok()
        );
        let mut child = record(None, Some(raw.clone()));
        child.workflow_id = email_summary_recovery_child(receipt, Uuid::new_v4());
        assert!(validate_source(&child, &request, SOURCE_VERSION).is_ok());
        child.workflow_id = format!("{}:recovery:not-a-uuid", super::super::workflow_id(receipt));
        assert!(matches!(
            validate_source(&child, &request, SOURCE_VERSION),
            Err(RecoveryError::Conflict)
        ));
        let mut renamed = record(None, Some(raw.clone()));
        renamed.name = Some(WORKFLOW.into());
        assert!(matches!(
            validate_source(&renamed, &request, SOURCE_VERSION),
            Err(RecoveryError::Conflict)
        ));
        assert!(matches!(
            validate_source(
                &record(None, Some(raw.clone())),
                &request,
                "another-version"
            ),
            Err(RecoveryError::Version)
        ));
        let other = synthetic_request(Uuid::new_v4());
        let mut moved = record(None, Some(serde_json::to_string(&other).unwrap()));
        moved.workflow_id = super::super::workflow_id(receipt);
        assert!(matches!(
            validate_source(&moved, &request, SOURCE_VERSION),
            Err(RecoveryError::Conflict)
        ));
    }
}
