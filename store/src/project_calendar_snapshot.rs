//! Each matter's Google Calendar court dates as last synced, for pages that must not wait on Google.

use std::collections::HashMap;

use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// One court date on a matter's calendar.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Event {
    pub event_id: String,
    pub ical_uid: Option<String>,
    pub title: String,
    pub starts_at: DateTime<FixedOffset>,
    pub duration_minutes: Option<u32>,
    /// The Deadline the event mirrors, as Google holds it.
    pub deadline_id: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub events: Vec<Event>,
    pub synced_at: DateTime<Utc>,
}

/// A matter whose recorded calendar is synced.
#[derive(Clone, Debug)]
pub struct Target {
    pub project_id: Uuid,
    pub code: String,
    pub calendar_id: String,
}

/// Every Firm with a matter to sync.
///
/// # Errors
/// The read fails.
pub async fn firms(pg: &PostgresDb) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT firm_id FROM project
         WHERE firm_id IS NOT NULL AND calendar_id IS NOT NULL AND status IN ('open','closed') ORDER BY 1",
    )
    .fetch_all(pg.pool())
    .await
}

/// The Firm's matters with a recorded calendar.
///
/// # Errors
/// The read fails.
pub async fn targets(pg: &PostgresDb, firm_id: Uuid) -> Result<Vec<Target>, sqlx::Error> {
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, code, calendar_id FROM project
         WHERE firm_id = $1 AND calendar_id IS NOT NULL AND status IN ('open','closed') ORDER BY id",
    )
    .bind(firm_id)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(project_id, code, calendar_id)| Target {
            project_id,
            code,
            calendar_id,
        })
        .collect())
}

/// Replace a matter's snapshot after a successful read of its calendar.
///
/// # Errors
/// The write fails.
pub async fn save(pg: &PostgresDb, target: &Target, events: &[Event]) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO project_calendar_snapshot (project_id,calendar_id,events) VALUES ($1,$2,$3)
         ON CONFLICT (project_id) DO UPDATE
         SET calendar_id = EXCLUDED.calendar_id, events = EXCLUDED.events, synced_at = clock_timestamp()",
    )
    .bind(target.project_id)
    .bind(&target.calendar_id)
    .bind(Json(events))
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// The snapshots of these matters' current calendars. One taken from a replaced calendar is left out.
///
/// # Errors
/// The read fails.
pub async fn for_projects(
    pg: &PostgresDb,
    project_ids: &[Uuid],
) -> Result<HashMap<Uuid, Snapshot>, sqlx::Error> {
    let rows: Vec<(Uuid, Json<Vec<Event>>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT s.project_id, s.events, s.synced_at FROM project_calendar_snapshot s
         JOIN project p ON p.id = s.project_id AND p.calendar_id = s.calendar_id
         WHERE s.project_id = ANY($1)",
    )
    .bind(project_ids)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, Json(events), synced_at)| (id, Snapshot { events, synced_at }))
        .collect())
}
