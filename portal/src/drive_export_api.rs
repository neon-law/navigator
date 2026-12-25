//! Starting and reading a Project's Drive Export.
//!
//! The CD run on `main` starts the export and polls the same door until it
//! ends. Navigator does the copying in the background, so no document and no
//! Drive credential reaches the runner. If this process stops mid-export, the
//! next poll takes the lock again and the export continues.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use cloud::drive::{ExportDrives, GoogleExportDrives};
use futures::future::BoxFuture;
use serde::Deserialize;
use store::drive_export::{self, DriveExportError, Export, ExportLock, ExportRun, RunStatus};
use store::postgres::PostgresDb;
use store::projects::Project;
use uuid::Uuid;

use crate::api::{bad_request, ApiError, ApiState, AuthedSession, LawyerSession};
use crate::session::{DriveExportScope, SessionScope};

pub(crate) const DRIVE_EXPORT_ENDPOINT: &str = "/app/api/drive-export";

/// One export at a time per process: a run holds one document in memory.
static RUNNING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
const RUN_TIMEOUT: Duration = Duration::from_mins(30);

impl From<DriveExportError> for ApiError {
    fn from(error: DriveExportError) -> Self {
        Self::Db(error.to_string())
    }
}

/// `POST /app/api/drive-export` — start this CD run's export, or report where it stands.
pub(crate) async fn start(
    State(state): State<ApiState>,
    authed: AuthedSession,
) -> Result<Response, ApiError> {
    let Some(SessionScope::DriveExport(scope)) = &authed.0.scope else {
        return Err(ApiError::Forbidden);
    };
    let run = start_with(&state, scope, Arc::new(GoogleExportDrives)).await?;
    Ok(Json(run).into_response())
}

async fn start_with(
    state: &ApiState,
    scope: &DriveExportScope,
    drives: Arc<dyn ExportDrives>,
) -> Result<ExportRun, ApiError> {
    let project = store::projects::find_by_id(&state.application_store, scope.project_id)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?
        .ok_or(ApiError::NotFound)?;
    let run = drive_export::begin(project.id, &scope.run_key, &scope.commit_sha).await?;
    if run.status != RunStatus::Running {
        return Ok(run);
    }
    let destination = match project.firm_id {
        Some(firm_id) => store::firms::export_drive(firm_id)
            .await
            .map_err(|error| ApiError::Db(error.to_string()))?,
        None => None,
    };
    let Some(drive_id) = destination else {
        return Ok(drive_export::finish_without_destination(project.id, &scope.run_key).await?);
    };
    let Some(lock) = drive_export::try_lock(project.id).await? else {
        return Ok(run);
    };
    start_locked(state, scope, project, drive_id, lock, drives).await
}

/// Start the export this lock admits. The run that held the lock before may
/// have been this one, so its record is read again.
async fn start_locked(
    state: &ApiState,
    scope: &DriveExportScope,
    project: Project,
    drive_id: String,
    lock: ExportLock,
    drives: Arc<dyn ExportDrives>,
) -> Result<ExportRun, ApiError> {
    let run = drive_export::begin(project.id, &scope.run_key, &scope.commit_sha).await?;
    if run.status == RunStatus::Running {
        let run_key = scope.run_key.clone();
        let state = state.clone();
        let work = async move {
            let outcome = export(&state, &project, &drive_id, &lock, drives.as_ref()).await;
            record(project.id, &run_key, outcome).await;
            drop(lock);
        };
        // A spawned task enters its own database scope.
        let pg = PostgresDb::application()
            .await
            .map_err(DriveExportError::from)?;
        tokio::spawn(carry_out(pg, Box::pin(work)));
    }
    Ok(run)
}

/// Run `work` against `pg`. When that database refuses, the run stays open and
/// the next poll starts it again.
async fn carry_out(pg: PostgresDb, work: BoxFuture<'static, ()>) {
    if let Err(error) = PostgresDb::with_application_db(pg, work).await {
        tracing::error!(%error, "Drive Export: not started");
    }
}

async fn record(
    project_id: Uuid,
    run_key: &str,
    outcome: Result<drive_export::ExportReport, DriveExportError>,
) {
    if let Err(error) = drive_export::finish(project_id, run_key, outcome).await {
        tracing::error!(%project_id, %error, "Drive Export: outcome not recorded");
    }
}

async fn export(
    state: &ApiState,
    project: &Project,
    drive_id: &str,
    lock: &ExportLock,
    drives: &dyn ExportDrives,
) -> Result<store::drive_export::ExportReport, DriveExportError> {
    let _turn = RUNNING.acquire().await;
    let run = async {
        let drive = drives.open(drive_id).await?;
        Export {
            application_store: &state.application_store,
            storage: &state.storage,
            drive: drive.as_ref(),
            drive_id,
        }
        .run(lock, project)
        .await
    };
    tokio::time::timeout(RUN_TIMEOUT, run)
        .await
        .unwrap_or(Err(DriveExportError::TimedOut))
}

#[derive(Deserialize)]
pub(crate) struct LatestQuery {
    commit: String,
}

/// `GET /app/api/projects/{id}/drive-export?commit=<sha>` — the latest export
/// recorded for one merge commit.
pub(crate) async fn latest(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(id): Path<Uuid>,
    Query(query): Query<LatestQuery>,
) -> Result<Response, ApiError> {
    let commit = query.commit.to_ascii_lowercase();
    if commit.len() != 40 || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(bad_request(
            "invalid_commit",
            "`commit` must be a full commit id.",
        ));
    }
    let lens = store::access::matter_lens(
        &state.application_store,
        session.person_id,
        session.role,
        id,
    )
    .await
    .map_err(ApiError::Db)?;
    // Paths in a report can name internal documents.
    if !matches!(lens, Some(store::access::ProjectLens::Lawyer)) {
        return Err(ApiError::NotFound);
    }
    let run = drive_export::for_commit(id, &commit)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(run).into_response())
}

#[cfg(test)]
mod tests;
