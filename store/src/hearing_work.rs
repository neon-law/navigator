//! Hearing work lives on its Deadline and is read only by authorized caller surfaces.

use std::collections::HashMap;

use chrono::{DateTime, FixedOffset, Utc};
use model::hearing_work::{self, HearingWork, OutcomeReport, ReportInput};
use sqlx::types::Json;
use uuid::Uuid;

use crate::postgres::PostgresDb;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("hearing work storage unavailable")]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Review(#[from] crate::deadline_proposals::Error),
    #[error("hearing not found")]
    NotFound,
    #[error("only the responsible lawyer may write objectives")]
    Forbidden,
    #[error("{0}")]
    Invalid(&'static str),
}

struct LockedHearing {
    due_at: DateTime<FixedOffset>,
    owner_person_id: Option<Uuid>,
    hearing_work: Json<HearingWork>,
}

async fn lock(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    deadline: Uuid,
) -> Result<LockedHearing, Error> {
    let (due_at, owner_person_id, hearing_work) = sqlx::query_as(
        "SELECT due_at, owner_person_id, hearing_work FROM project_deadlines
         WHERE id=$1 AND project_id=$2 AND due_on IS NULL AND status <> 'cancelled'
           AND (category IN ('hearing','trial_day') OR (category IS NULL AND calendar_role='hearing'))
         FOR UPDATE",
    )
    .bind(deadline)
    .bind(project)
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?;
    Ok(LockedHearing {
        due_at,
        owner_person_id,
        hearing_work,
    })
}

/// Read hearing work for the already authorized Deadline IDs.
pub async fn read(
    pg: &PostgresDb,
    deadlines: &[Uuid],
) -> Result<HashMap<Uuid, HearingWork>, Error> {
    let rows: Vec<(Uuid, Json<HearingWork>)> = sqlx::query_as(
        "SELECT id, hearing_work FROM project_deadlines WHERE id=ANY($1) AND hearing_work <> '{}'::jsonb",
    )
    .bind(deadlines)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, Json(work))| (id, work))
        .collect())
}

/// Activity Log dates on one participating Project.
pub async fn activity(pg: &PostgresDb, project: Uuid) -> Result<Vec<DateTime<Utc>>, Error> {
    Ok(sqlx::query_scalar(
        "SELECT (hearing_work->'report'->>'filed_at')::timestamptz AS filed_at
         FROM project_deadlines WHERE project_id=$1 AND jsonb_typeof(hearing_work->'report') = 'object'
         ORDER BY filed_at DESC",
    ).bind(project).fetch_all(pg.pool()).await?)
}

/// Set ordered objectives before the hearing starts.
pub async fn objectives(
    pg: &PostgresDb,
    project: Uuid,
    deadline: Uuid,
    actor: Uuid,
    lines: Vec<String>,
    now: DateTime<Utc>,
    dry_run: bool,
) -> Result<HearingWork, Error> {
    let objectives = hearing_work::objectives(lines).map_err(Error::Invalid)?;
    let mut tx = pg.pool().begin().await?;
    let row = lock(&mut tx, project, deadline).await?;
    if row.owner_person_id != Some(actor) {
        return Err(Error::Forbidden);
    }
    let Json(mut work) = row.hearing_work;
    if now >= row.due_at || work.report.is_some() {
        return Err(Error::Invalid("objectives close when the hearing starts"));
    }
    work.objectives = objectives;
    if !dry_run {
        save(&mut tx, deadline, &work).await?;
        tx.commit().await?;
    }
    Ok(work)
}

/// Record the appearance and its next date in the same transaction.
#[allow(clippy::too_many_arguments)]
pub async fn report(
    pg: &PostgresDb,
    project: Uuid,
    deadline: Uuid,
    actor: Uuid,
    input: ReportInput,
    zone: chrono_tz::Tz,
    now: DateTime<Utc>,
    dry_run: bool,
) -> Result<HearingWork, Error> {
    let mut tx = pg.pool().begin().await?;
    crate::deadline_proposals::lock(&mut tx, project).await?;
    let row = lock(&mut tx, project, deadline).await?;
    let Json(mut work) = row.hearing_work;
    if let Some(report) = &work.report {
        if report.filed_by == actor && report.details == input {
            return Ok(work);
        }
        return Err(Error::Invalid("this hearing already has an outcome report"));
    }
    if now < row.due_at {
        return Err(Error::Invalid("file the outcome after the hearing starts"));
    }
    input
        .validate(work.objectives.len(), row.due_at)
        .map_err(Error::Invalid)?;
    let next_proposal_id = match (input.next_at, dry_run) {
        (Some(at), false) => {
            Some(crate::deadline_proposals::stage_reported(&mut tx, project, at, zone).await?)
        }
        _ => None,
    };
    work.report = Some(OutcomeReport {
        filed_by: actor,
        filed_at: now,
        next_proposal_id,
        details: input,
    });
    if !dry_run {
        save(&mut tx, deadline, &work).await?;
        tx.commit().await?;
    }
    Ok(work)
}

async fn save(
    conn: &mut sqlx::PgConnection,
    deadline: Uuid,
    work: &HearingWork,
) -> Result<(), Error> {
    sqlx::query("UPDATE project_deadlines SET hearing_work=$2 WHERE id=$1")
        .bind(deadline)
        .bind(Json(work))
        .execute(conn)
        .await?;
    Ok(())
}
