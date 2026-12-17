//! Committed Task and Deadline changes and filed Hearing outcomes.
//!
//! Every Task write records a `project_task_events` row and every Deadline write a `project_deadline_events` row,
//! whichever surface made it (CLI, portal, API, or a change made on the Project Calendar and reconciled back). Reading
//! those rows is how the Project's private Slack channel hears of every change without each writer remembering to post.

use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// Which record a change belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangedItem {
    Task,
    Deadline,
    HearingOutcome,
}

impl ChangedItem {
    /// The word the portal's item drawer uses in `/app/items/{kind}/{id}`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Deadline => "deadline",
            Self::HearingOutcome => "hearing",
        }
    }
}

/// One audited change to a Task or a Deadline.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectChange {
    /// The audit row's own id: one notice per change.
    pub event_id: Uuid,
    pub project_id: Uuid,
    pub item: ChangedItem,
    pub item_id: Uuid,
    /// A Task event's kind (`created`, `state_changed`, `details_changed`, `deleted`, …). Deadline rows carry none.
    pub event_kind: Option<String>,
    /// "google" for a change made on the item's Project Calendar event.
    pub source: Option<String>,
    pub before: Option<serde_json::Value>,
    pub after: serde_json::Value,
    pub occurred_at: DateTime<Utc>,
}

macro_rules! tasks {
    () => {
        "SELECT e.id, t.project_id, 'task' AS item, t.id AS item_id, e.event_kind, e.source, \
         e.before_state, e.after_state, e.occurred_at \
         FROM project_task_events e JOIN project_task t ON t.id = e.project_task_id"
    };
}

macro_rules! deadlines {
    () => {
        "SELECT e.id, d.project_id, 'deadline' AS item, d.id AS item_id, NULL::text AS event_kind, \
         e.source, e.before_state, e.after_state, e.occurred_at \
         FROM project_deadline_events e JOIN project_deadlines d ON d.id = e.deadline_id"
    };
}

macro_rules! hearing_outcomes {
    () => {
        "SELECT d.id, d.project_id, 'hearing' AS item, d.id AS item_id, NULL::text AS event_kind,
         'lawyer'::text AS source, NULL::jsonb AS before_state,
         jsonb_build_object('title', d.title, 'due_at', d.due_at,
                            'filed_by', d.hearing_work->'report'->>'filed_by') AS after_state,
         (d.hearing_work->'report'->>'filed_at')::timestamptz AS occurred_at
         FROM project_deadlines d WHERE jsonb_typeof(d.hearing_work->'report')='object'"
    };
}

/// Every notice candidate recorded in the requested window, oldest first.
///
/// # Errors
/// PostgreSQL is unavailable or refuses the read.
pub async fn since(
    pg: &PostgresDb,
    since: DateTime<Utc>,
) -> Result<Vec<ProjectChange>, sqlx::Error> {
    let rows = sqlx::query(concat!(
        tasks!(),
        " WHERE e.occurred_at >= $1 UNION ALL ",
        deadlines!(),
        " WHERE e.occurred_at >= $1 UNION ALL ",
        hearing_outcomes!(),
        " AND (d.hearing_work->'report'->>'filed_at')::timestamptz >= $1 ORDER BY occurred_at, id"
    ))
    .bind(since)
    .fetch_all(pg.pool())
    .await?;
    rows.iter().map(change).collect()
}

/// One recorded change, read again by its audit row's id; `None` when no such row exists.
///
/// # Errors
/// PostgreSQL is unavailable or refuses the read.
pub async fn find(
    pg: &PostgresDb,
    item: ChangedItem,
    event_id: Uuid,
) -> Result<Option<ProjectChange>, sqlx::Error> {
    let query = match item {
        ChangedItem::Task => sqlx::query(concat!(tasks!(), " WHERE e.id = $1")),
        ChangedItem::Deadline => sqlx::query(concat!(deadlines!(), " WHERE e.id = $1")),
        ChangedItem::HearingOutcome => sqlx::query(concat!(hearing_outcomes!(), " AND d.id = $1")),
    };
    query
        .bind(event_id)
        .fetch_optional(pg.pool())
        .await?
        .as_ref()
        .map(change)
        .transpose()
}

fn change(row: &sqlx::postgres::PgRow) -> Result<ProjectChange, sqlx::Error> {
    Ok(ProjectChange {
        event_id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        item: match row.try_get::<&str, _>("item")? {
            "task" => ChangedItem::Task,
            "hearing" => ChangedItem::HearingOutcome,
            _ => ChangedItem::Deadline,
        },
        item_id: row.try_get("item_id")?,
        event_kind: row.try_get("event_kind")?,
        source: row.try_get("source")?,
        before: row
            .try_get::<Option<sqlx::types::Json<serde_json::Value>>, _>("before_state")?
            .map(|json| json.0),
        after: row
            .try_get::<sqlx::types::Json<serde_json::Value>, _>("after_state")?
            .0,
        occurred_at: row.try_get("occurred_at")?,
    })
}
