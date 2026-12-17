//! Hearing work lives on its Deadline and is read only by authorized caller surfaces.

use std::collections::HashMap;

use chrono::{DateTime, FixedOffset, Utc};
pub use model::hearing_coverage::hearing_href;
pub use model::hearing_work::ReportInput;
use model::hearing_work::{
    self, BriefInput, CoverageAction, CoverageOffer, HearingBrief, HearingRevision, HearingWork,
    OutcomeReport,
};
pub use model::project_deadlines::HearingMode;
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
    #[error("this lawyer cannot perform the hearing action")]
    Forbidden,
    #[error("{0}")]
    Invalid(&'static str),
}

struct LockedHearing {
    due_at: DateTime<FixedOffset>,
    owner_person_id: Option<Uuid>,
    calendar_sequence: Option<i64>,
    hearing_work: Json<HearingWork>,
}

async fn lock(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    deadline: Uuid,
) -> Result<LockedHearing, Error> {
    let (due_at, owner_person_id, calendar_sequence, hearing_work) = sqlx::query_as(
        "SELECT due_at, owner_person_id, calendar_sequence, hearing_work FROM project_deadlines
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
        calendar_sequence,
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

/// Record preparation against the current hearing revision.
pub async fn brief(
    pg: &PostgresDb,
    project: Uuid,
    deadline: Uuid,
    actor: Uuid,
    revision: HearingRevision,
    input: BriefInput,
    now: DateTime<Utc>,
) -> Result<HearingWork, Error> {
    let input = input.validate().map_err(Error::Invalid)?;
    let mut tx = pg.pool().begin().await?;
    let row = lock(&mut tx, project, deadline).await?;
    if row.owner_person_id != Some(actor) {
        return Err(Error::Forbidden);
    }
    let Json(mut work) = row.hearing_work;
    if now >= row.due_at || work.report.is_some() {
        return Err(Error::Invalid(
            "the hearing brief closes when the hearing starts",
        ));
    }
    if revision.starts_at != row.due_at || revision.calendar_sequence != row.calendar_sequence {
        return Err(Error::Invalid("reload the Hearing before saving the brief"));
    }
    if work
        .current_brief(row.due_at, row.calendar_sequence)
        .is_some_and(|brief| brief.details == input)
    {
        return Ok(work);
    }
    work.brief = Some(HearingBrief {
        recorded_by: actor,
        recorded_at: now,
        revision,
        details: input,
    });
    save(&mut tx, deadline, &work).await?;
    tx.commit().await?;
    Ok(work)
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
    if work
        .appearance_lawyer(row.due_at, row.calendar_sequence, row.owner_person_id)
        .is_some_and(|lawyer| lawyer != actor)
    {
        return Err(Error::Forbidden);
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

/// Offer or independently accept coverage for the current Hearing schedule.
pub async fn coverage(
    pg: &PostgresDb,
    project: Uuid,
    deadline: Uuid,
    actor: Uuid,
    action: CoverageAction,
    now: DateTime<Utc>,
) -> Result<HearingWork, Error> {
    let mut tx = pg.pool().begin().await?;
    let row = lock(&mut tx, project, deadline).await?;
    let Json(mut work) = row.hearing_work;
    if work.report.is_some() || now >= row.due_at {
        return Err(Error::Invalid("coverage closes when the hearing starts"));
    }
    match action {
        CoverageAction::Offer {
            offer_id,
            substitute,
        } => {
            if row.owner_person_id != Some(actor) || actor == substitute {
                return Err(Error::Forbidden);
            }
            if let Some(saved) = work.coverage.iter().find(|offer| offer.id == offer_id) {
                if saved.substitute == substitute && saved.responsible == actor {
                    return Ok(work);
                }
                return Err(Error::Invalid("the coverage offer ID is already in use"));
            }
            let admitted: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                  SELECT FROM person_project_role ppr JOIN person p ON p.id=ppr.person_id
                  WHERE ppr.project_id=$1 AND ppr.person_id=$2 AND NOT ppr.is_client_dri
                    AND NOT (ppr.participation=ANY($3))
                    AND p.role IN ('lawyer','admin','owner')
                )",
            )
            .bind(project)
            .bind(substitute)
            .bind(crate::projects::PARTICIPATION_CLIENT_SIDE)
            .fetch_one(&mut *tx)
            .await?;
            if !admitted {
                return Err(Error::NotFound);
            }
            if offer_id.is_nil() {
                return Err(Error::Invalid("the coverage offer requires an ID"));
            }
            work.coverage.push(CoverageOffer {
                id: offer_id,
                responsible: actor,
                substitute,
                calendar_sequence: row.calendar_sequence,
                starts_at: row.due_at,
                offered_at: now,
                accepted_at: None,
            });
        }
        CoverageAction::Accept { offer_id } => {
            let current = work
                .current_coverage(row.owner_person_id, row.calendar_sequence, row.due_at)
                .filter(|offer| offer.id == offer_id)
                .ok_or(Error::Invalid("the proposed coverage is no longer current"))?;
            if current.substitute != actor {
                return Err(Error::Forbidden);
            }
            if current.accepted_at.is_some() {
                return Ok(work);
            }
            let current = work.coverage.last_mut().ok_or(Error::NotFound)?;
            current.accepted_at = Some(now);
        }
    }
    save(&mut tx, deadline, &work).await?;
    tx.commit().await?;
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
