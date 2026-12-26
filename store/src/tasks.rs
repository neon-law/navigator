//! Assignable matter work with audited state transitions, stored relationally
//! in PostgreSQL.
//!
//! A Task is work someone does, with a workflow state. It is deliberately a
//! different noun from a Deadline — a Deadline is a docket obligation the date
//! binds, where a miss is a malpractice event; a Task is assignable work whose
//! state moves todo → in_progress → done. See `docs/glossary/task.md`.
//!
//! The model follows the `project_costs.rs` pattern: PostgreSQL-native, integer
//! identifiers, typed errors, and an event-sourced audit trail whose writes the
//! database itself enforces (a mutation without an actor and event kind is
//! refused; events are immutable; rows are retained — done is a transition,
//! never a delete).
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Row, Transaction};
use uuid::Uuid;

use crate::postgres::PostgresDb;
use crate::project_deadlines::FilingRecord;

#[derive(Debug, thiserror::Error)]
pub enum ProjectTaskError {
    #[error("invalid Project task: {0}")]
    Invalid(&'static str),
    #[error("task state cannot move from {from} to {to}")]
    Transition {
        from: &'static str,
        to: &'static str,
    },
    #[error("assignee must be a participant on the Project")]
    AssigneeNotParticipant,
    /// Resolution evidence must name a record on the Task's own Project; a record elsewhere or nowhere is refused
    /// alike, so the refusal discloses nothing about other Projects.
    #[error("evidence must belong to the Task's Project")]
    EvidenceOutsideProject,
    #[error("Project task was not found")]
    NotFound,
    #[error("database operation failed")]
    Database(#[from] sqlx::Error),
    #[error("PostgreSQL is unavailable")]
    Postgres(#[from] crate::postgres::PostgresError),
}

/// The workflow state of a Task. The only legal moves are one step forward;
/// `done` closes the row and is a transition, never a delete. The stored
/// word — `as_str` — is also the wire word: the serde form round-trips
/// through the same vocabulary the transition command speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Todo,
    InProgress,
    Done,
}

impl TaskState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::InProgress => "in_progress",
            Self::Done => "done",
        }
    }

    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Todo, Self::InProgress) | (Self::InProgress, Self::Done)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTask {
    pub id: Uuid,
    pub project_id: Uuid,
    pub title: String,
    pub body: Option<String>,
    pub assignee_id: Option<Uuid>,
    pub due_on: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<DateTime<Utc>>,
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_id: Option<Uuid>,
    /// The e-filing system, filing code, and court-filing skill of the paper this Task tracks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filing: Option<FilingRecord>,
    /// Why a done Task is done, and the same-Project evidence that shows it. Only a done Task carries one.
    #[serde(default)]
    pub resolution: Option<TaskResolution>,
    /// What still blocks an open Task and the next action. Recording it leaves the state and due date alone.
    #[serde(default)]
    pub blocker: Option<TaskBlocker>,
    pub inserted_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
}

/// How a Task came to be done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcome {
    Completed,
    AlreadyDone,
    Superseded,
    NoActionNeeded,
}

impl TaskOutcome {
    /// The stored and wire word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::AlreadyDone => "already_done",
            Self::Superseded => "superseded",
            Self::NoActionNeeded => "no_action_needed",
        }
    }

    /// Parse the stored and wire word.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        [
            Self::Completed,
            Self::AlreadyDone,
            Self::Superseded,
            Self::NoActionNeeded,
        ]
        .into_iter()
        .find(|outcome| outcome.as_str() == raw)
    }
}

/// The kind of Project record a Resolution cites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    /// A Project Document (an `asset` row).
    Document,
    Notation,
    Deadline,
    Communication,
}

impl EvidenceKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Notation => "notation",
            Self::Deadline => "deadline",
            Self::Communication => "communication",
        }
    }

    /// Parse the stored and wire word.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        [
            Self::Document,
            Self::Notation,
            Self::Deadline,
            Self::Communication,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == raw)
    }

    /// The live record of this kind with this id on this Project.
    const fn lookup(self) -> &'static str {
        match self {
            Self::Document => {
                "SELECT EXISTS(SELECT 1 FROM asset WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL)"
            }
            Self::Notation => "SELECT EXISTS(SELECT 1 FROM notation WHERE id=$1 AND project_id=$2)",
            Self::Deadline => {
                "SELECT EXISTS(SELECT 1 FROM project_deadlines WHERE id=$1 AND project_id=$2)"
            }
            Self::Communication => {
                "SELECT EXISTS(SELECT 1 FROM communication WHERE id=$1 AND project_id=$2)"
            }
        }
    }
}

/// One record a Resolution cites, on the Task's own Project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceLink {
    pub kind: EvidenceKind,
    pub id: Uuid,
}

/// The most evidence links one Resolution carries.
pub const MAX_EVIDENCE: usize = 20;

/// A Resolution as a caller proposes it; the store adds who recorded it and when.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolutionInput {
    pub outcome: TaskOutcome,
    pub explanation: String,
    #[serde(default)]
    pub evidence: Vec<EvidenceLink>,
}

/// A done Task's recorded Resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskResolution {
    pub outcome: TaskOutcome,
    pub explanation: String,
    pub evidence: Vec<EvidenceLink>,
    pub recorded_by: Uuid,
    pub recorded_at: DateTime<Utc>,
}

/// A blocker note as a caller proposes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockerInput {
    pub note: String,
    #[serde(default)]
    pub next_action: Option<String>,
}

/// An open Task's recorded blocker and next action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskBlocker {
    pub note: String,
    #[serde(default)]
    pub next_action: Option<String>,
    pub recorded_by: Uuid,
    pub recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTaskEvent {
    pub id: Uuid,
    pub actor_person_id: Uuid,
    pub event_kind: String,
    /// "google" for a change made on the task's event in Google Calendar.
    #[serde(default)]
    pub source: Option<String>,
    pub before_state: Option<serde_json::Value>,
    pub after_state: serde_json::Value,
    pub occurred_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProjectTask {
    pub title: String,
    pub body: Option<String>,
    /// A participant on the same Project; refused otherwise.
    pub assignee_id: Option<Uuid>,
    pub due_on: Option<NaiveDate>,
    #[serde(default)]
    pub filing: Option<FilingRecord>,
}

/// The supplied details replace their current values. A blank body clears it.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskUpdate {
    pub title: Option<String>,
    pub body: Option<String>,
    pub due_on: Option<NaiveDate>,
    /// `Some(None)` clears the filing record.
    #[serde(skip)]
    pub filing: Option<Option<FilingRecord>>,
}

fn parse_state(raw: &str) -> Result<TaskState, ProjectTaskError> {
    match raw {
        "todo" => Ok(TaskState::Todo),
        "in_progress" => Ok(TaskState::InProgress),
        "done" => Ok(TaskState::Done),
        _ => Err(ProjectTaskError::Invalid("state")),
    }
}

fn from_row(row: &sqlx::postgres::PgRow) -> Result<ProjectTask, ProjectTaskError> {
    Ok(ProjectTask {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        title: row.try_get("title")?,
        body: row.try_get("body")?,
        assignee_id: row.try_get("assignee_id")?,
        due_on: row.try_get("due_on")?,
        due_at: row.try_get("due_at")?,
        state: parse_state(&row.try_get::<String, _>("state")?)?,
        deadline_id: row.try_get("deadline_id")?,
        filing: row
            .try_get::<Option<sqlx::types::Json<FilingRecord>>, _>("filing")?
            .map(|json| json.0),
        resolution: row
            .try_get::<Option<sqlx::types::Json<TaskResolution>>, _>("resolution")?
            .map(|json| json.0),
        blocker: row
            .try_get::<Option<sqlx::types::Json<TaskBlocker>>, _>("blocker")?
            .map(|json| json.0),
        inserted_at: row.try_get("inserted_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn validate(input: &NewProjectTask) -> Result<(), ProjectTaskError> {
    validate_details(input.title.trim(), input.body.as_deref().map(str::trim))
}

/// A filing record, normalized; the API names the allowed systems before it gets here.
fn checked_filing(filing: Option<&FilingRecord>) -> Result<Option<FilingRecord>, ProjectTaskError> {
    filing
        .cloned()
        .map(FilingRecord::validate)
        .transpose()
        .map_err(|_| ProjectTaskError::Invalid("filing"))
}

fn validate_details(title: &str, body: Option<&str>) -> Result<(), ProjectTaskError> {
    if title.is_empty() || title.len() > 300 {
        return Err(ProjectTaskError::Invalid("title"));
    }
    if body.is_some_and(|body| body.is_empty() || body.len() > 2000) {
        return Err(ProjectTaskError::Invalid("body"));
    }
    Ok(())
}

pub(crate) async fn set_audit_context(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    actor_id: Uuid,
    kind: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT set_config('navigator.project_task_actor',$1,true), \
         set_config('navigator.project_task_event_kind',$2,true)",
    )
    .bind(actor_id.to_string())
    .bind(kind)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Resolve live Tasks in the Project lifecycle transaction and retain every state change.
pub(crate) async fn close_for_project(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    actor: Uuid,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    set_audit_context(tx, actor, "state_changed").await?;
    sqlx::query("SELECT set_config('navigator.project_task_source','project_close',true)")
        .execute(&mut **tx)
        .await?;
    let resolution = TaskResolution {
        outcome: TaskOutcome::NoActionNeeded,
        explanation: "Project closed.".into(),
        evidence: Vec::new(),
        recorded_by: actor,
        recorded_at: now,
    };
    sqlx::query(
        "UPDATE project_task SET state='done', updated_at=$2, resolution=$3, blocker=NULL
         WHERE project_id=$1 AND deleted_at IS NULL AND state <> 'done'",
    )
    .bind(project_id)
    .bind(now)
    .bind(sqlx::types::Json(resolution))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The assignee must already hold a participation row on the Project. The
/// composite foreign key refuses an outsider at the database too; this check
/// gives the caller a typed denial instead of a constraint violation.
async fn require_participant(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    person_id: Uuid,
) -> Result<(), ProjectTaskError> {
    sqlx::query("SELECT id FROM person_project_role WHERE project_id=$1 AND person_id=$2")
        .bind(project_id)
        .bind(person_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ProjectTaskError::AssigneeNotParticipant)?;
    Ok(())
}

/// Create a Task on a Project. The Project must already be mirrored to
/// PostgreSQL; the row starts in the `todo` state.
pub async fn create(
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewProjectTask,
) -> Result<ProjectTask, ProjectTaskError> {
    create_task(pg, project_id, actor_id, input, None).await
}

pub(crate) async fn create_task(
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewProjectTask,
    handoff: Option<&crate::task_handoffs::Handoff>,
) -> Result<ProjectTask, ProjectTaskError> {
    let mut tx = pg.0.begin().await?;
    let task = create_task_on(&mut tx, project_id, actor_id, input, handoff).await?;
    tx.commit().await?;
    Ok(task)
}

pub(crate) async fn create_task_on(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewProjectTask,
    handoff: Option<&crate::task_handoffs::Handoff>,
) -> Result<ProjectTask, ProjectTaskError> {
    insert_task_on(tx, Uuid::new_v4(), project_id, actor_id, input, handoff).await
}

pub(crate) async fn insert_task_on(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    project_id: Uuid,
    actor_id: Uuid,
    input: &NewProjectTask,
    handoff: Option<&crate::task_handoffs::Handoff>,
) -> Result<ProjectTask, ProjectTaskError> {
    validate(input)?;
    let filing = checked_filing(input.filing.as_ref())?;
    let now = Utc::now();
    let status: String = sqlx::query_scalar("SELECT status FROM project WHERE id=$1 FOR SHARE")
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ProjectTaskError::Invalid(
            "Project is not mirrored to PostgreSQL",
        ))?;
    if status != "open" {
        return Err(ProjectTaskError::Invalid(
            "Tasks can only be added to an open Project.",
        ));
    }
    if let Some(assignee_id) = input.assignee_id {
        require_participant(tx, project_id, assignee_id).await?;
    }
    set_audit_context(tx, actor_id, "created").await?;
    sqlx::query(
        "INSERT INTO project_task(id,project_id,title,body,assignee_id,due_on,state,inserted_at,updated_at,handoff,filing) \
         VALUES($1,$2,$3,$4,$5,$6,'todo',$7,$7,$8,$9)",
    )
    .bind(id)
    .bind(project_id)
    .bind(input.title.trim())
    .bind(input.body.as_deref().map(str::trim))
    .bind(input.assignee_id)
    .bind(input.due_on)
    .bind(now)
    .bind(handoff.map(sqlx::types::Json))
    .bind(filing.map(sqlx::types::Json))
    .execute(&mut **tx)
    .await?;
    fetch_for_update(tx, id).await
}

/// Assign or reassign a Task. The assignee must be a participant on the
/// Project; `None` clears the assignment. Repeating the current assignee is a
/// no-op that records no event.
pub async fn assign(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    assignee_id: Option<Uuid>,
) -> Result<ProjectTask, ProjectTaskError> {
    let now = Utc::now();
    let mut tx = pg.0.begin().await?;
    let before = fetch_for_update(&mut tx, id).await?;
    if before.assignee_id == assignee_id {
        return Ok(before);
    }
    if let Some(assignee_id) = assignee_id {
        require_participant(&mut tx, before.project_id, assignee_id).await?;
    }
    set_audit_context(&mut tx, actor_id, "assignee_changed").await?;
    sqlx::query("UPDATE project_task SET assignee_id=$2,updated_at=$3 WHERE id=$1")
        .bind(id)
        .bind(assignee_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let updated = fetch_for_update(&mut tx, id).await?;
    tx.commit().await?;
    Ok(updated)
}

/// A person leaving a matter hands back their open Tasks on it: each `todo` or `in_progress` Task assigned to them
/// becomes unassigned, journaled as an `assignee_changed` event naming `actor_id`. Done Tasks keep their assignee as
/// history. Returns how many were unassigned.
pub async fn unassign_open_for_departure(
    pg: &PostgresDb,
    project_id: Uuid,
    person_id: Uuid,
    actor_id: Uuid,
) -> Result<u64, ProjectTaskError> {
    let mut tx = pg.0.begin().await?;
    set_audit_context(&mut tx, actor_id, "assignee_changed").await?;
    let done = sqlx::query(
        "UPDATE project_task SET assignee_id=NULL,updated_at=$3 \
         WHERE project_id=$1 AND assignee_id=$2 AND state <> 'done'",
    )
    .bind(project_id)
    .bind(person_id)
    .bind(Utc::now())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(done)
}

/// Move a Task one step forward along todo → in_progress → done. The row is
/// retained in every state.
pub async fn transition(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    next: TaskState,
) -> Result<ProjectTask, ProjectTaskError> {
    transition_from(pg, id, actor_id, next, None, None).await
}

/// Move a Task one step forward and, when the step is to `done`, record its Resolution in the same audited write.
/// A Resolution on any other step is refused. Reaching `done` clears the open-work blocker note; the Task Event keeps
/// it.
///
/// # Errors
/// As [`transition`], plus [`ProjectTaskError::Invalid`] for a malformed Resolution and
/// [`ProjectTaskError::EvidenceOutsideProject`] for evidence that is not on the Task's Project.
pub async fn transition_with_resolution(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    next: TaskState,
    resolution: Option<&ResolutionInput>,
) -> Result<ProjectTask, ProjectTaskError> {
    transition_from(pg, id, actor_id, next, None, resolution).await
}

async fn transition_from(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
    next: TaskState,
    source: Option<&str>,
    resolution: Option<&ResolutionInput>,
) -> Result<ProjectTask, ProjectTaskError> {
    let now = Utc::now();
    if resolution.is_some() && next != TaskState::Done {
        return Err(ProjectTaskError::Invalid("resolution"));
    }
    let mut tx = pg.0.begin().await?;
    if let Some(source) = source {
        sqlx::query("SELECT set_config('navigator.project_task_source',$1,true)")
            .bind(source)
            .execute(&mut *tx)
            .await?;
    }
    let before = fetch_for_update(&mut tx, id).await?;
    if !before.state.can_transition_to(next) {
        return Err(ProjectTaskError::Transition {
            from: before.state.as_str(),
            to: next.as_str(),
        });
    }
    let resolution = match resolution {
        Some(input) => {
            Some(checked_resolution(&mut tx, before.project_id, actor_id, input, now).await?)
        }
        None => None,
    };
    set_audit_context(&mut tx, actor_id, "state_changed").await?;
    sqlx::query(
        "UPDATE project_task SET state=$2,updated_at=$3,resolution=$4, \
         blocker=CASE WHEN $2='done' THEN NULL ELSE blocker END WHERE id=$1",
    )
    .bind(id)
    .bind(next.as_str())
    .bind(now)
    .bind(resolution.map(sqlx::types::Json))
    .execute(&mut *tx)
    .await?;
    let updated = fetch_for_update(&mut tx, id).await?;
    tx.commit().await?;
    Ok(updated)
}

/// The Resolution a caller proposed, checked and stamped with who recorded it and when. Every evidence link must name
/// a live record on `project_id`.
async fn checked_resolution(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    actor_id: Uuid,
    input: &ResolutionInput,
    now: DateTime<Utc>,
) -> Result<TaskResolution, ProjectTaskError> {
    let explanation = input.explanation.trim();
    if explanation.is_empty() || explanation.len() > 2000 {
        return Err(ProjectTaskError::Invalid("explanation"));
    }
    let mut evidence: Vec<EvidenceLink> = Vec::new();
    for link in &input.evidence {
        if !evidence.contains(link) {
            evidence.push(*link);
        }
    }
    if evidence.len() > MAX_EVIDENCE {
        return Err(ProjectTaskError::Invalid("evidence"));
    }
    for link in &evidence {
        let found: bool = sqlx::query_scalar(link.kind.lookup())
            .bind(link.id)
            .bind(project_id)
            .fetch_one(&mut **tx)
            .await?;
        if !found {
            return Err(ProjectTaskError::EvidenceOutsideProject);
        }
    }
    Ok(TaskResolution {
        outcome: input.outcome,
        explanation: explanation.to_owned(),
        evidence,
        recorded_by: actor_id,
        recorded_at: now,
    })
}

/// Correct the Resolution of a done Task on `project_id`. The new Resolution replaces the current one on the row and
/// the `resolution_recorded` Task Event keeps the one it replaced.
///
/// # Errors
/// [`ProjectTaskError::NotFound`] off the Project, [`ProjectTaskError::Invalid`] for an open Task or a malformed
/// Resolution, and [`ProjectTaskError::EvidenceOutsideProject`] for evidence elsewhere.
pub async fn record_resolution(
    pg: &PostgresDb,
    project_id: Uuid,
    id: Uuid,
    actor_id: Uuid,
    input: &ResolutionInput,
) -> Result<ProjectTask, ProjectTaskError> {
    let now = Utc::now();
    let mut tx = pg.0.begin().await?;
    let before = fetch_for_update(&mut tx, id).await?;
    if before.project_id != project_id {
        return Err(ProjectTaskError::NotFound);
    }
    if before.state != TaskState::Done {
        return Err(ProjectTaskError::Invalid("an open task has no resolution"));
    }
    let resolution = checked_resolution(&mut tx, project_id, actor_id, input, now).await?;
    set_audit_context(&mut tx, actor_id, "resolution_recorded").await?;
    sqlx::query("UPDATE project_task SET resolution=$2,updated_at=$3 WHERE id=$1")
        .bind(id)
        .bind(sqlx::types::Json(resolution))
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let updated = fetch_for_update(&mut tx, id).await?;
    tx.commit().await?;
    Ok(updated)
}

/// Record, replace, or (with `None`) clear the blocker note on an open Task on `project_id`. The state and due date
/// stay as they are; the `blocker_noted` Task Event keeps the prior note.
///
/// # Errors
/// [`ProjectTaskError::NotFound`] off the Project and [`ProjectTaskError::Invalid`] for a done Task or a blank or
/// oversized note.
pub async fn set_blocker(
    pg: &PostgresDb,
    project_id: Uuid,
    id: Uuid,
    actor_id: Uuid,
    input: Option<&BlockerInput>,
) -> Result<ProjectTask, ProjectTaskError> {
    let now = Utc::now();
    let blocker = input
        .map(|input| {
            let note = input.note.trim();
            if note.is_empty() || note.len() > 1000 {
                return Err(ProjectTaskError::Invalid("blocker"));
            }
            let next_action = input
                .next_action
                .as_deref()
                .map(str::trim)
                .filter(|next| !next.is_empty());
            if next_action.is_some_and(|next| next.len() > 500) {
                return Err(ProjectTaskError::Invalid("next action"));
            }
            Ok(TaskBlocker {
                note: note.to_owned(),
                next_action: next_action.map(str::to_owned),
                recorded_by: actor_id,
                recorded_at: now,
            })
        })
        .transpose()?;
    let mut tx = pg.0.begin().await?;
    let before = fetch_for_update(&mut tx, id).await?;
    if before.project_id != project_id {
        return Err(ProjectTaskError::NotFound);
    }
    if before.state == TaskState::Done {
        return Err(ProjectTaskError::Invalid("a done task has no blocker"));
    }
    if blocker.is_none() && before.blocker.is_none() {
        return Ok(before);
    }
    set_audit_context(&mut tx, actor_id, "blocker_noted").await?;
    sqlx::query("UPDATE project_task SET blocker=$2,updated_at=$3 WHERE id=$1")
        .bind(id)
        .bind(blocker.map(sqlx::types::Json))
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let updated = fetch_for_update(&mut tx, id).await?;
    tx.commit().await?;
    Ok(updated)
}

/// How long after a check-off its Undo still works, for Tasks and Deadlines alike.
pub const UNDO_MINUTES: i64 = 5;

/// Undo a check-off: put a Task back where it stood before `actor_id` marked it done, within [`UNDO_MINUTES`] of that.
/// Only the person who checked it off may undo it; after the window, done is final as always. A check-off that took
/// a Task from to do straight to done (two recorded steps) returns it to to do. The move back is audited like any
/// other state change.
pub async fn undo_done(
    pg: &PostgresDb,
    id: Uuid,
    actor_id: Uuid,
) -> Result<ProjectTask, ProjectTaskError> {
    type UndoStep = (Uuid, Option<String>, DateTime<Utc>, Option<String>);
    let mut tx = pg.0.begin().await?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT p.status FROM project p JOIN project_task t ON t.project_id=p.id
         WHERE t.id=$1 FOR SHARE OF p",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let before = fetch_for_update(&mut tx, id).await?;
    if status.as_deref() != Some("open") {
        return Err(ProjectTaskError::Invalid(
            "Tasks can only be reopened on an open Project.",
        ));
    }
    if before.state != TaskState::Done {
        return Ok(before);
    }
    // The last two state changes, newest first: who made each, the state it left, and when.
    let steps: Vec<UndoStep> = sqlx::query_as(
        "SELECT actor_person_id, before_state->>'state', occurred_at, source FROM project_task_events \
         WHERE project_task_id=$1 AND event_kind='state_changed' ORDER BY occurred_at DESC, id DESC LIMIT 2",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let now = Utc::now();
    let window = chrono::Duration::minutes(UNDO_MINUTES);
    let Some((by, left, at, source)) = steps.first() else {
        return Err(ProjectTaskError::Invalid(
            "this task was not checked off here",
        ));
    };
    if source.as_deref() == Some("project_close") || *by != actor_id || now - *at > window {
        return Err(ProjectTaskError::Invalid(
            "only a check-off made in the last five minutes, by the same person, can be undone",
        ));
    }
    let restore = match (left.as_deref(), steps.get(1)) {
        (Some("in_progress"), Some((first_by, Some(first_left), first_at, _)))
            if first_by == by
                && first_left == "todo"
                && *at - *first_at < chrono::Duration::seconds(5) =>
        {
            TaskState::Todo
        }
        (Some("todo"), _) => TaskState::Todo,
        _ => TaskState::InProgress,
    };
    set_audit_context(&mut tx, actor_id, "state_changed").await?;
    // Reopening withdraws the Resolution from the row; the Task Event keeps it.
    sqlx::query("UPDATE project_task SET state=$2,updated_at=$3,resolution=NULL WHERE id=$1")
        .bind(id)
        .bind(restore.as_str())
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let updated = fetch_for_update(&mut tx, id).await?;
    tx.commit().await?;
    Ok(updated)
}

/// Edit the details of a Task on the given Project, preserving its workflow state and assignee.
pub async fn update(
    pg: &PostgresDb,
    project_id: Uuid,
    id: Uuid,
    actor_id: Uuid,
    patch: &TaskUpdate,
) -> Result<ProjectTask, ProjectTaskError> {
    update_from(pg, project_id, id, actor_id, patch, None).await
}

/// A date or title a lawyer changed on the task's event in Google Calendar (Waleed, 2026-12-05). The history names the
/// task's assignee, or else whoever created it, and says the change came from Google.
///
/// # Errors
/// As [`update`].
pub async fn update_from_google(
    pg: &PostgresDb,
    project_id: Uuid,
    id: Uuid,
    patch: &TaskUpdate,
) -> Result<ProjectTask, ProjectTaskError> {
    let task = find_by_id(pg, id).await?;
    let actor = google_actor(pg, &task).await?;
    update_from(pg, project_id, id, actor, patch, Some("google")).await
}

/// Who stands behind a change made in Google Calendar: the task's assignee, or else whoever created it.
async fn google_actor(pg: &PostgresDb, task: &ProjectTask) -> Result<Uuid, ProjectTaskError> {
    let creator: Option<Uuid> = sqlx::query_scalar(
        "SELECT actor_person_id FROM project_task_events WHERE project_task_id=$1 AND event_kind='created' LIMIT 1",
    )
    .bind(task.id)
    .fetch_optional(&pg.0)
    .await?;
    task.assignee_id
        .or(creator)
        .ok_or(ProjectTaskError::NotFound)
}

/// A task whose event a lawyer deleted in Google Calendar: `note` is added to its body and it is checked off, since a
/// task has no cancelled state (Waleed, 2026-12-08). The history says both changes came from Google.
///
/// # Errors
/// As [`update`] and [`transition`].
pub async fn complete_from_google(
    pg: &PostgresDb,
    project_id: Uuid,
    id: Uuid,
    note: &str,
) -> Result<ProjectTask, ProjectTaskError> {
    let task = find_by_id(pg, id).await?;
    let body = match task
        .body
        .as_deref()
        .map(str::trim)
        .filter(|body| !body.is_empty())
    {
        Some(body) => format!("{body}\n\n{note}"),
        None => note.to_string(),
    };
    let patch = TaskUpdate {
        title: None,
        body: Some(body),
        due_on: None,
        filing: None,
    };
    let mut task = update_from_google(pg, project_id, id, &patch).await?;
    let actor = google_actor(pg, &task).await?;
    for next in [TaskState::InProgress, TaskState::Done] {
        if task.state.can_transition_to(next) {
            task = transition_from(pg, id, actor, next, Some("google"), None).await?;
        }
    }
    Ok(task)
}

async fn update_from(
    pg: &PostgresDb,
    project_id: Uuid,
    id: Uuid,
    actor_id: Uuid,
    patch: &TaskUpdate,
    source: Option<&str>,
) -> Result<ProjectTask, ProjectTaskError> {
    let mut tx = pg.0.begin().await?;
    if let Some(source) = source {
        sqlx::query("SELECT set_config('navigator.project_task_source',$1,true)")
            .bind(source)
            .execute(&mut *tx)
            .await?;
    }
    let before = fetch_for_update(&mut tx, id).await?;
    if before.project_id != project_id {
        return Err(ProjectTaskError::NotFound);
    }
    let title = patch
        .title
        .as_deref()
        .map_or(before.title.as_str(), str::trim);
    let body = match patch.body.as_deref().map(str::trim) {
        Some("") => None,
        Some(body) => Some(body),
        None => before.body.as_deref(),
    };
    let due_on = patch.due_on.or(before.due_on);
    validate_details(title, body)?;
    let filing = match &patch.filing {
        Some(filing) => checked_filing(filing.as_ref())?,
        None => before.filing.clone(),
    };
    if title == before.title
        && body == before.body.as_deref()
        && due_on == before.due_on
        && filing == before.filing
    {
        return Ok(before);
    }
    set_audit_context(&mut tx, actor_id, "details_changed").await?;
    sqlx::query("UPDATE project_task SET title=$2,body=$3,due_on=$4,due_at=CASE WHEN due_on=$4 THEN due_at END,filing=$5,updated_at=now() WHERE id=$1")
        .bind(id)
        .bind(title)
        .bind(body)
        .bind(due_on)
        .bind(filing.map(sqlx::types::Json))
        .execute(&mut *tx)
        .await?;
    let updated = fetch_for_update(&mut tx, id).await?;
    tx.commit().await?;
    Ok(updated)
}

/// Remove a Task from the Project's working views and retain its audit history.
pub async fn delete(
    pg: &PostgresDb,
    project_id: Uuid,
    id: Uuid,
    actor_id: Uuid,
) -> Result<(), ProjectTaskError> {
    let mut tx = pg.0.begin().await?;
    set_audit_context(&mut tx, actor_id, "deleted").await?;
    let updated = sqlx::query(
        "UPDATE project_task SET deleted_at=now(),assignee_id=NULL,updated_at=now() \
         WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(project_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ProjectTaskError::NotFound);
    }
    tx.commit().await?;
    Ok(())
}

/// A Project's tasks: open work first by due date, then done work last.
pub async fn list_for_project(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Vec<ProjectTask>, ProjectTaskError> {
    list_for_projects(pg, &[project_id]).await
}

/// Tasks across the caller's authorized matter set.
pub async fn list_for_projects(
    pg: &PostgresDb,
    project_ids: &[Uuid],
) -> Result<Vec<ProjectTask>, ProjectTaskError> {
    sqlx::query(
        "SELECT id,project_id,title,body,assignee_id,due_on,due_at,state,inserted_at,updated_at, \
         (handoff->>'deadline_id')::uuid AS deadline_id,filing,resolution,blocker \
         FROM project_task WHERE project_id=ANY($1) AND deleted_at IS NULL \
         ORDER BY (state='done'), due_on NULLS LAST, id",
    )
    .bind(project_ids)
    .fetch_all(&pg.0)
    .await?
    .iter()
    .map(from_row)
    .collect()
}

pub async fn find_by_id(pg: &PostgresDb, id: Uuid) -> Result<ProjectTask, ProjectTaskError> {
    fetch(pg, id).await
}

/// Read the immutable audit history of one Project task.
pub async fn list_events(
    pg: &PostgresDb,
    id: Uuid,
) -> Result<Vec<ProjectTaskEvent>, ProjectTaskError> {
    let rows = sqlx::query(
        "SELECT id,actor_person_id,event_kind,before_state,after_state,occurred_at,source \
         FROM project_task_events WHERE project_task_id=$1 ORDER BY occurred_at,id",
    )
    .bind(id)
    .fetch_all(&pg.0)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(ProjectTaskEvent {
                id: row.try_get("id")?,
                actor_person_id: row.try_get("actor_person_id")?,
                event_kind: row.try_get("event_kind")?,
                source: row.try_get("source")?,
                before_state: row
                    .try_get::<Option<sqlx::types::Json<serde_json::Value>>, _>("before_state")?
                    .map(|json| json.0),
                after_state: row
                    .try_get::<sqlx::types::Json<serde_json::Value>, _>("after_state")?
                    .0,
                occurred_at: row.try_get("occurred_at")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(Into::into)
}

pub(crate) async fn fetch_for_update(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> Result<ProjectTask, ProjectTaskError> {
    sqlx::query(
        "SELECT id,project_id,title,body,assignee_id,due_on,due_at,state,inserted_at,updated_at, \
         (handoff->>'deadline_id')::uuid AS deadline_id,filing,resolution,blocker \
         FROM project_task WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()?
    .ok_or(ProjectTaskError::NotFound)
}

async fn fetch(pg: &PostgresDb, id: Uuid) -> Result<ProjectTask, ProjectTaskError> {
    sqlx::query(
        "SELECT id,project_id,title,body,assignee_id,due_on,due_at,state,inserted_at,updated_at, \
         (handoff->>'deadline_id')::uuid AS deadline_id,filing,resolution,blocker \
         FROM project_task WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(&pg.0)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()?
    .ok_or(ProjectTaskError::NotFound)
}

#[cfg(test)]
mod tests {
    use super::{parse_state, validate, NewProjectTask, ProjectTaskError, TaskState};

    fn input() -> NewProjectTask {
        NewProjectTask {
            title: "Serve discovery responses".into(),
            body: None,
            assignee_id: None,
            due_on: None,
            filing: None,
        }
    }

    #[test]
    fn outcome_and_evidence_words_round_trip() {
        use super::{EvidenceKind, TaskOutcome};
        for outcome in [
            TaskOutcome::Completed,
            TaskOutcome::AlreadyDone,
            TaskOutcome::Superseded,
            TaskOutcome::NoActionNeeded,
        ] {
            assert_eq!(TaskOutcome::parse(outcome.as_str()), Some(outcome));
        }
        for kind in [
            EvidenceKind::Document,
            EvidenceKind::Notation,
            EvidenceKind::Deadline,
            EvidenceKind::Communication,
        ] {
            assert_eq!(EvidenceKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(TaskOutcome::parse("finished"), None);
        assert_eq!(EvidenceKind::parse("folder"), None);
    }

    #[test]
    fn accepts_a_titled_task() {
        assert!(validate(&input()).is_ok());
    }

    #[test]
    fn refuses_an_untitled_or_oversized_title() {
        let mut value = input();
        value.title = "   ".into();
        assert!(matches!(
            validate(&value),
            Err(ProjectTaskError::Invalid("title"))
        ));
        let mut value = input();
        value.title = "x".repeat(301);
        assert!(matches!(
            validate(&value),
            Err(ProjectTaskError::Invalid("title"))
        ));
    }

    #[test]
    fn refuses_a_blank_or_oversized_body() {
        let mut value = input();
        value.body = Some("   ".into());
        assert!(matches!(
            validate(&value),
            Err(ProjectTaskError::Invalid("body"))
        ));
        let mut value = input();
        value.body = Some("x".repeat(2001));
        assert!(matches!(
            validate(&value),
            Err(ProjectTaskError::Invalid("body"))
        ));
    }

    #[test]
    fn state_moves_one_step_forward_only() {
        assert!(TaskState::Todo.can_transition_to(TaskState::InProgress));
        assert!(TaskState::InProgress.can_transition_to(TaskState::Done));
        assert!(!TaskState::Todo.can_transition_to(TaskState::Done));
        assert!(!TaskState::Done.can_transition_to(TaskState::InProgress));
        assert!(!TaskState::Todo.can_transition_to(TaskState::Todo));
    }

    #[test]
    fn state_round_trips_through_its_stored_word() {
        for state in [TaskState::Todo, TaskState::InProgress, TaskState::Done] {
            assert!(matches!(parse_state(state.as_str()), Ok(parsed) if parsed == state));
            // The stored word is the wire word: serde speaks the same
            // vocabulary the transition command does.
            assert_eq!(
                serde_json::to_value(state).unwrap(),
                serde_json::Value::String(state.as_str().into())
            );
        }
        assert!(matches!(
            parse_state("archived"),
            Err(ProjectTaskError::Invalid("state"))
        ));
    }
    // The remaining assertions need a live PostgreSQL: participant-only
    // assignment, transition validation, and the trigger-written audit rows.
    // They share the canonical-schema fixture used across the store crate.
    mod database {
        use super::super::{
            assign, create, delete, find_by_id, list_events, list_for_project, record_resolution,
            set_blocker, transition, transition_with_resolution, undo_done, update, BlockerInput,
            EvidenceKind, EvidenceLink, NewProjectTask, ProjectTaskError, ResolutionInput,
            TaskOutcome, TaskState, TaskUpdate,
        };
        use crate::postgres::fixtures::{connect, fresh_schema};
        use crate::postgres::PostgresDb;
        use sqlx::Row;
        use uuid::Uuid;

        struct Seed {
            project_id: Uuid,
            assignee: Uuid,
            outsider: Uuid,
        }

        async fn person(pg: &PostgresDb, name: &str) -> Uuid {
            let unique = Uuid::new_v4().simple().to_string();
            let id: Uuid = sqlx::query(
                "INSERT INTO person (id,name,email,role) VALUES ($1,$2,$3,'lawyer') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(format!("Synthetic {name}"))
            .bind(format!("{unique}@example.com"))
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            id
        }

        async fn seed(pg: &PostgresDb) -> Seed {
            let project_id = seed_project(pg).await;
            let assignee = person(pg, "Assignee").await;
            let outsider = person(pg, "Outsider").await;
            sqlx::query("INSERT INTO person_project_role (person_id,project_id,participation) VALUES ($1,$2,'lawyer')")
                .bind(assignee)
                .bind(project_id)
                .execute(pg.pool())
                .await
                .unwrap();
            Seed {
                project_id,
                assignee,
                outsider,
            }
        }

        async fn seed_project(pg: &PostgresDb) -> Uuid {
            let jurisdiction: Uuid = sqlx::query(
                "INSERT INTO jurisdiction (id,name,code) VALUES ($1,$2,'TSK') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(format!(
                "Synthetic Task Jurisdiction {}",
                Uuid::new_v4().simple()
            ))
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let entity_type: Uuid =
                sqlx::query("INSERT INTO entity_type (id,name) VALUES ($1,$2) RETURNING id")
                    .bind(Uuid::new_v4())
                    .bind(format!(
                        "Synthetic Task Entity Type {}",
                        Uuid::new_v4().simple()
                    ))
                    .fetch_one(pg.pool())
                    .await
                    .unwrap()
                    .get(0);
            let entity: Uuid = sqlx::query(
                "INSERT INTO entity (id,name,entity_type_id,jurisdiction_id) VALUES ($1,'Synthetic Task Entity',$2,$3) RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(entity_type)
            .bind(jurisdiction)
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let project_id: Uuid = sqlx::query(
                "INSERT INTO project (id,code,name,status,entity_id) VALUES ($1,$2,'Synthetic Task Matter','open',$3) RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(format!("task-{}", Uuid::new_v4().simple()))
            .bind(entity)
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            project_id
        }

        fn task_input(assignee: Option<Uuid>) -> NewProjectTask {
            NewProjectTask {
                title: "Serve discovery responses".into(),
                body: None,
                assignee_id: assignee,
                due_on: None,
                filing: None,
            }
        }

        #[tokio::test]
        async fn closing_a_project_keeps_its_scheduling_records_and_prevents_new_work() {
            use crate::projects::DeadlineClose;

            for (choice, expected) in [
                (DeadlineClose::Cancel, "cancelled"),
                (DeadlineClose::Complete, "complete"),
            ] {
                crate::test_support::with_required_postgres(async {
                    let pg = PostgresDb::application().await.unwrap();
                    let seed = seed(&pg).await;
                    let project = seed.project_id;
                    let lawyer = seed.assignee;
                    let input = task_input(Some(lawyer));
                    let task = create(&pg, project, lawyer, &input).await.unwrap();
                    let deadline = Uuid::now_v7();
                    sqlx::query(
                        "INSERT INTO project_deadlines (id,project_id,title,due_at,authority_kind,authority,source,status,calendar_role,category,inserted_at,updated_at)
                         VALUES ($1,$2,'Synthetic deadline',now(),'internal','Checklist','lawyer','open','firm','internal',now(),now())",
                    )
                    .bind(deadline)
                    .bind(project)
                    .execute(pg.pool())
                    .await
                    .unwrap();

                    let now = chrono::Utc::now();
                    let mut tx = pg.pool().begin().await.unwrap();
                    super::super::close_for_project(&mut tx, project, lawyer, now)
                        .await.unwrap();
                    crate::postgres::project_deadlines::close_for_project(&mut tx, project, lawyer, choice, now)
                        .await.unwrap();
                    sqlx::query("UPDATE project SET status='closed',closed_at=$2 WHERE id=$1")
                        .bind(project)
                        .bind(now.to_rfc3339())
                        .execute(&mut *tx)
                        .await.unwrap();
                    tx.commit().await.unwrap();
                    let (status, completed): (String, bool) = sqlx::query_as(
                        "SELECT status, completed_at IS NOT NULL FROM project_deadlines WHERE id=$1",
                    )
                    .bind(deadline)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
                    assert_eq!(status, expected);
                    assert_eq!(completed, choice == DeadlineClose::Complete);
                    assert_eq!(find_by_id(&pg, task.id).await.unwrap().state, TaskState::Done);
                    assert!(matches!(undo_done(&pg, task.id, lawyer).await,
                        Err(ProjectTaskError::Invalid("Tasks can only be reopened on an open Project."))));
                    assert!(matches!(create(&pg, project, lawyer, &input).await,
                        Err(ProjectTaskError::Invalid("Tasks can only be added to an open Project."))));
                })
                .await;
            }
        }

        #[tokio::test]
        async fn a_filing_record_reads_back_and_clears() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let mut input = task_input(None);
            input.filing = Some(crate::project_deadlines::FilingRecord {
                efiling_system: "nyscef".into(),
                filing_code: Some(String::new()),
                court_skill: Some("new-york-supreme-efiling".into()),
            });
            let created = create(&pg, seed.project_id, seed.assignee, &input)
                .await
                .unwrap();
            let stored = find_by_id(&pg, created.id).await.unwrap().filing.unwrap();
            assert_eq!(stored.efiling_system, "nyscef");
            assert_eq!(stored.filing_code, None);
            let cleared = update(
                &pg,
                seed.project_id,
                created.id,
                seed.assignee,
                &TaskUpdate {
                    filing: Some(None),
                    ..TaskUpdate::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(cleared.filing, None);
        }

        #[tokio::test]
        async fn editing_and_deleting_are_scoped_and_audited() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let created = create(
                &pg,
                seed.project_id,
                actor,
                &task_input(Some(seed.assignee)),
            )
            .await
            .unwrap();
            let different_project = Uuid::new_v4();
            let due = chrono::NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
            let patch = TaskUpdate {
                body: Some("Verify the filing date".into()),
                due_on: Some(due),
                ..TaskUpdate::default()
            };
            assert!(matches!(
                update(&pg, different_project, created.id, actor, &patch).await,
                Err(ProjectTaskError::NotFound)
            ));
            let edited = update(&pg, seed.project_id, created.id, actor, &patch)
                .await
                .unwrap();
            assert_eq!(edited.due_on, Some(due));
            assert_eq!(edited.title, created.title);
            assert_eq!(edited.assignee_id, created.assignee_id);
            assert_eq!(
                update(&pg, seed.project_id, created.id, actor, &patch)
                    .await
                    .unwrap(),
                edited
            );
            assert!(matches!(
                delete(&pg, different_project, created.id, actor).await,
                Err(ProjectTaskError::NotFound)
            ));
            delete(&pg, seed.project_id, created.id, actor)
                .await
                .unwrap();
            assert!(matches!(
                find_by_id(&pg, created.id).await,
                Err(ProjectTaskError::NotFound)
            ));
            assert!(list_for_project(&pg, seed.project_id)
                .await
                .unwrap()
                .is_empty());
            assert!(matches!(
                update(&pg, seed.project_id, created.id, actor, &patch).await,
                Err(ProjectTaskError::NotFound)
            ));
            assert!(matches!(
                delete(&pg, seed.project_id, created.id, actor).await,
                Err(ProjectTaskError::NotFound)
            ));
            let events = list_events(&pg, created.id).await.unwrap();
            let kinds: Vec<_> = events
                .iter()
                .map(|event| event.event_kind.as_str())
                .collect();
            assert_eq!(kinds, ["created", "details_changed", "deleted"]);
            assert_eq!(
                events[2].before_state.as_ref().unwrap()["due_on"],
                due.to_string()
            );
            assert!(events[2].after_state["deleted_at"].is_string());
        }

        #[tokio::test]
        async fn assignment_requires_a_project_participant() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;

            // Creating with, or assigning later to, a non-participant is denied.
            assert!(matches!(
                create(
                    &pg,
                    seed.project_id,
                    actor,
                    &task_input(Some(seed.outsider))
                )
                .await,
                Err(ProjectTaskError::AssigneeNotParticipant)
            ));
            let created = create(&pg, seed.project_id, actor, &task_input(None))
                .await
                .unwrap();
            assert_eq!(created.state, TaskState::Todo);
            assert!(matches!(
                assign(&pg, created.id, actor, Some(seed.outsider)).await,
                Err(ProjectTaskError::AssigneeNotParticipant)
            ));

            // A participant is acceptable, at create and by later assignment.
            let assigned = create(
                &pg,
                seed.project_id,
                actor,
                &task_input(Some(seed.assignee)),
            )
            .await
            .unwrap();
            assert_eq!(assigned.assignee_id, Some(seed.assignee));
            let reassigned = assign(&pg, created.id, actor, Some(seed.assignee))
                .await
                .unwrap();
            assert_eq!(reassigned.assignee_id, Some(seed.assignee));
        }

        #[tokio::test]
        async fn transitions_move_one_step_forward_and_done_is_retained() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let created = create(&pg, seed.project_id, actor, &task_input(None))
                .await
                .unwrap();

            // Skipping the middle state is refused, as is any backward move.
            assert!(matches!(
                transition(&pg, created.id, actor, TaskState::Done).await,
                Err(ProjectTaskError::Transition {
                    from: "todo",
                    to: "done"
                })
            ));
            assert!(matches!(
                transition(&pg, created.id, actor, TaskState::Todo).await,
                Err(ProjectTaskError::Transition {
                    from: "todo",
                    to: "todo"
                })
            ));

            let in_progress = transition(&pg, created.id, actor, TaskState::InProgress)
                .await
                .unwrap();
            assert_eq!(in_progress.state, TaskState::InProgress);
            let done = transition(&pg, created.id, actor, TaskState::Done)
                .await
                .unwrap();
            assert_eq!(done.state, TaskState::Done);

            // Done is a transition, never a delete: the row remains readable.
            let retained = crate::tasks::find_by_id(&pg, created.id).await.unwrap();
            assert_eq!(retained.id, created.id);
            assert_eq!(retained.state, TaskState::Done);
            assert!(matches!(
                transition(&pg, created.id, actor, TaskState::InProgress).await,
                Err(ProjectTaskError::Transition {
                    from: "done",
                    to: "in_progress"
                })
            ));
        }

        #[tokio::test]
        async fn a_fresh_check_off_can_be_undone_by_its_author_only() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let other = person(&pg, "Other").await;

            // A check-off from to do (two recorded steps) goes back to to do.
            let straight = create(&pg, seed.project_id, actor, &task_input(None))
                .await
                .unwrap();
            transition(&pg, straight.id, actor, TaskState::InProgress)
                .await
                .unwrap();
            transition(&pg, straight.id, actor, TaskState::Done)
                .await
                .unwrap();
            assert!(matches!(
                undo_done(&pg, straight.id, other).await,
                Err(ProjectTaskError::Invalid(_))
            ));
            let undone = undo_done(&pg, straight.id, actor).await.unwrap();
            assert_eq!(undone.state, TaskState::Todo);
            // Undoing an open task changes nothing.
            assert_eq!(
                undo_done(&pg, straight.id, actor).await.unwrap().state,
                TaskState::Todo
            );

            // Past the window, done is final.
            transition(&pg, straight.id, actor, TaskState::InProgress)
                .await
                .unwrap();
            transition(&pg, straight.id, actor, TaskState::Done)
                .await
                .unwrap();
            sqlx::raw_sql(
                "ALTER TABLE project_task_events DISABLE TRIGGER project_task_events_immutable; \
                 UPDATE project_task_events SET occurred_at = occurred_at - interval '10 minutes'; \
                 ALTER TABLE project_task_events ENABLE TRIGGER project_task_events_immutable",
            )
            .execute(&pg.0)
            .await
            .unwrap();
            assert!(matches!(
                undo_done(&pg, straight.id, actor).await,
                Err(ProjectTaskError::Invalid(_))
            ));
            // An imported Task that arrived done has no check-off to undo.
            sqlx::raw_sql(
                "ALTER TABLE project_task_events DISABLE TRIGGER project_task_events_immutable; \
                 DELETE FROM project_task_events; \
                 ALTER TABLE project_task_events ENABLE TRIGGER project_task_events_immutable",
            )
            .execute(&pg.0)
            .await
            .unwrap();
            assert!(matches!(
                undo_done(&pg, straight.id, actor).await,
                Err(ProjectTaskError::Invalid(
                    "this task was not checked off here"
                ))
            ));
        }

        /// A filed Document on `project_id`, the evidence a Resolution cites.
        #[tokio::test]
        async fn repeating_an_assignee_is_a_no_op_and_none_clears_it() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let created = create(
                &pg,
                seed.project_id,
                actor,
                &task_input(Some(seed.assignee)),
            )
            .await
            .unwrap();
            let events = list_events(&pg, created.id).await.unwrap().len();
            let repeated = assign(&pg, created.id, actor, Some(seed.assignee))
                .await
                .unwrap();
            assert_eq!(repeated.updated_at, created.updated_at);
            assert_eq!(list_events(&pg, created.id).await.unwrap().len(), events);
            let cleared = assign(&pg, created.id, actor, None).await.unwrap();
            assert_eq!(cleared.assignee_id, None);
        }

        #[tokio::test]
        async fn undo_returns_a_check_off_made_after_separate_work_to_in_progress() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let worked = create(&pg, seed.project_id, actor, &task_input(None))
                .await
                .unwrap();
            transition(&pg, worked.id, actor, TaskState::InProgress)
                .await
                .unwrap();
            // The work started a minute before the check-off, so they are two separate steps.
            sqlx::raw_sql(
                "ALTER TABLE project_task_events DISABLE TRIGGER project_task_events_immutable; \
                 UPDATE project_task_events SET occurred_at = occurred_at - interval '1 minute'; \
                 ALTER TABLE project_task_events ENABLE TRIGGER project_task_events_immutable",
            )
            .execute(&pg.0)
            .await
            .unwrap();
            transition(&pg, worked.id, actor, TaskState::Done)
                .await
                .unwrap();
            let undone = undo_done(&pg, worked.id, actor).await.unwrap();
            assert_eq!(undone.state, TaskState::InProgress);
        }

        #[tokio::test]
        async fn a_deletion_in_google_checks_off_a_task_and_leaves_its_note() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let bare = create(&pg, seed.project_id, actor, &task_input(None))
                .await
                .unwrap();
            let note = "Deleted in Google Calendar.";
            let done = super::super::complete_from_google(&pg, seed.project_id, bare.id, note)
                .await
                .unwrap();
            assert_eq!(done.state, TaskState::Done);
            assert_eq!(done.body.as_deref(), Some(note));

            // A Task already under way takes only the last step.
            let started = create(&pg, seed.project_id, actor, &task_input(None))
                .await
                .unwrap();
            transition(&pg, started.id, actor, TaskState::InProgress)
                .await
                .unwrap();
            let done = super::super::complete_from_google(&pg, seed.project_id, started.id, note)
                .await
                .unwrap();
            assert_eq!(done.state, TaskState::Done);
        }

        async fn filed_document(pg: &PostgresDb, project_id: Uuid) -> Uuid {
            sqlx::query_scalar(
                "INSERT INTO asset (storage_key,content_type,byte_size,sha256_hex,project_id,filename,kind) \
                 VALUES ('synthetic/filed.pdf','application/pdf',1,$1,$2,'filed-answer.pdf','pleading') RETURNING id",
            )
            .bind("0".repeat(64))
            .bind(project_id)
            .fetch_one(pg.pool())
            .await
            .unwrap()
        }

        fn filed(document: Uuid) -> ResolutionInput {
            ResolutionInput {
                outcome: TaskOutcome::Completed,
                explanation: "  The answer was filed and stamped.  ".into(),
                evidence: vec![
                    EvidenceLink {
                        kind: EvidenceKind::Document,
                        id: document,
                    };
                    2
                ],
            }
        }

        #[tokio::test]
        async fn completing_with_a_resolution_cites_a_filed_document_in_one_audited_write() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let document = filed_document(&pg, seed.project_id).await;
            let task = create(&pg, seed.project_id, seed.assignee, &task_input(None))
                .await
                .unwrap();
            transition(&pg, task.id, seed.assignee, TaskState::InProgress)
                .await
                .unwrap();
            // A Resolution belongs only to the step that finishes the Task.
            assert!(matches!(
                transition_with_resolution(
                    &pg,
                    task.id,
                    seed.assignee,
                    TaskState::InProgress,
                    Some(&filed(document))
                )
                .await,
                Err(ProjectTaskError::Invalid("resolution"))
            ));
            let done = transition_with_resolution(
                &pg,
                task.id,
                seed.assignee,
                TaskState::Done,
                Some(&filed(document)),
            )
            .await
            .unwrap();
            let resolution = done.resolution.clone().unwrap();
            assert_eq!(done.state, TaskState::Done);
            assert_eq!(resolution.outcome, TaskOutcome::Completed);
            assert_eq!(resolution.explanation, "The answer was filed and stamped.");
            assert_eq!(resolution.evidence.len(), 1, "duplicate links collapse");
            assert_eq!(resolution.recorded_by, seed.assignee);
            let listed = list_for_project(&pg, seed.project_id).await.unwrap();
            assert_eq!(listed[0].resolution, Some(resolution.clone()));
            let events = list_events(&pg, task.id).await.unwrap();
            let last = events.last().unwrap();
            assert_eq!(last.event_kind, "state_changed");
            assert_eq!(last.after_state["state"], "done");
            assert_eq!(
                last.after_state["resolution"]["evidence"][0],
                serde_json::json!({"kind": "document", "id": document})
            );
        }

        #[tokio::test]
        async fn a_blocker_on_an_open_task_keeps_its_state_and_due_date() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let mut input = task_input(None);
            input.due_on = Some("2026-12-18".parse().unwrap());
            let task = create(&pg, seed.project_id, seed.assignee, &input)
                .await
                .unwrap();
            let note = BlockerInput {
                note: "The draft still needs the client's signature.".into(),
                next_action: Some("Send the signer packet".into()),
            };
            let noted = set_blocker(&pg, seed.project_id, task.id, seed.assignee, Some(&note))
                .await
                .unwrap();
            assert_eq!(noted.state, TaskState::Todo);
            assert_eq!(noted.due_on, input.due_on);
            let blocker = noted.blocker.clone().unwrap();
            assert_eq!(
                blocker.next_action.as_deref(),
                Some("Send the signer packet")
            );
            assert_eq!(
                noted.resolution, None,
                "an open task and a done one read back apart"
            );
            assert!(matches!(
                set_blocker(
                    &pg,
                    seed.project_id,
                    task.id,
                    seed.assignee,
                    Some(&BlockerInput {
                        note: " ".into(),
                        next_action: None
                    })
                )
                .await,
                Err(ProjectTaskError::Invalid("blocker"))
            ));
            let kinds: Vec<String> = list_events(&pg, task.id)
                .await
                .unwrap()
                .into_iter()
                .map(|event| event.event_kind)
                .collect();
            assert_eq!(kinds, ["created", "blocker_noted"]);
            // Finishing the work clears the note from the row, not from history.
            transition(&pg, task.id, seed.assignee, TaskState::InProgress)
                .await
                .unwrap();
            let done = transition(&pg, task.id, seed.assignee, TaskState::Done)
                .await
                .unwrap();
            assert_eq!((done.blocker, done.resolution), (None, None));
            assert!(matches!(
                set_blocker(&pg, seed.project_id, task.id, seed.assignee, Some(&note)).await,
                Err(ProjectTaskError::Invalid(_))
            ));
        }

        #[tokio::test]
        async fn evidence_from_another_project_is_refused_and_nothing_changes() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let other = seed_project(&pg).await;
            let elsewhere = filed_document(&pg, other).await;
            let task = create(&pg, seed.project_id, seed.assignee, &task_input(None))
                .await
                .unwrap();
            transition(&pg, task.id, seed.assignee, TaskState::InProgress)
                .await
                .unwrap();
            for evidence in [
                EvidenceLink {
                    kind: EvidenceKind::Document,
                    id: elsewhere,
                },
                EvidenceLink {
                    kind: EvidenceKind::Deadline,
                    id: Uuid::new_v4(),
                },
            ] {
                let input = ResolutionInput {
                    evidence: vec![evidence],
                    ..filed(elsewhere)
                };
                assert!(matches!(
                    transition_with_resolution(
                        &pg,
                        task.id,
                        seed.assignee,
                        TaskState::Done,
                        Some(&input)
                    )
                    .await,
                    Err(ProjectTaskError::EvidenceOutsideProject)
                ));
            }
            let unchanged = find_by_id(&pg, task.id).await.unwrap();
            assert_eq!(unchanged.state, TaskState::InProgress);
            assert_eq!(list_events(&pg, task.id).await.unwrap().len(), 2);
        }

        #[tokio::test]
        async fn malformed_or_misplaced_blockers_are_refused() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let other = seed_project(&pg).await;
            let task = create(&pg, seed.project_id, seed.assignee, &task_input(None))
                .await
                .unwrap();
            let note = BlockerInput {
                note: "Waiting on the signer.".into(),
                next_action: Some("x".repeat(501)),
            };
            assert!(matches!(
                set_blocker(&pg, seed.project_id, task.id, seed.assignee, Some(&note)).await,
                Err(ProjectTaskError::Invalid("next action"))
            ));
            assert!(matches!(
                set_blocker(&pg, other, task.id, seed.assignee, None).await,
                Err(ProjectTaskError::NotFound)
            ));
            // Clearing a note that is not there records nothing; clearing a real one is audited.
            set_blocker(&pg, seed.project_id, task.id, seed.assignee, None)
                .await
                .unwrap();
            let note = BlockerInput {
                next_action: None,
                ..note
            };
            set_blocker(&pg, seed.project_id, task.id, seed.assignee, Some(&note))
                .await
                .unwrap();
            let cleared = set_blocker(&pg, seed.project_id, task.id, seed.assignee, None)
                .await
                .unwrap();
            assert_eq!(cleared.blocker, None);
            assert_eq!(list_events(&pg, task.id).await.unwrap().len(), 3);
        }

        #[tokio::test]
        async fn malformed_or_misplaced_resolutions_are_refused() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let other = seed_project(&pg).await;
            let task = create(&pg, seed.project_id, seed.assignee, &task_input(None))
                .await
                .unwrap();
            transition(&pg, task.id, seed.assignee, TaskState::InProgress)
                .await
                .unwrap();
            let blank = ResolutionInput {
                outcome: TaskOutcome::NoActionNeeded,
                explanation: "  ".into(),
                evidence: Vec::new(),
            };
            assert!(matches!(
                transition_with_resolution(
                    &pg,
                    task.id,
                    seed.assignee,
                    TaskState::Done,
                    Some(&blank)
                )
                .await,
                Err(ProjectTaskError::Invalid("explanation"))
            ));
            let crowded = ResolutionInput {
                explanation: "Superseded by the amended order.".into(),
                evidence: (0..21)
                    .map(|_| EvidenceLink {
                        kind: EvidenceKind::Notation,
                        id: Uuid::new_v4(),
                    })
                    .collect(),
                ..blank
            };
            assert!(matches!(
                transition_with_resolution(
                    &pg,
                    task.id,
                    seed.assignee,
                    TaskState::Done,
                    Some(&crowded)
                )
                .await,
                Err(ProjectTaskError::Invalid("evidence"))
            ));
            let unknown = ResolutionInput {
                evidence: vec![EvidenceLink {
                    kind: EvidenceKind::Communication,
                    id: Uuid::new_v4(),
                }],
                ..crowded.clone()
            };
            assert!(matches!(
                transition_with_resolution(
                    &pg,
                    task.id,
                    seed.assignee,
                    TaskState::Done,
                    Some(&unknown)
                )
                .await,
                Err(ProjectTaskError::EvidenceOutsideProject)
            ));
            let done = transition_with_resolution(
                &pg,
                task.id,
                seed.assignee,
                TaskState::Done,
                Some(&ResolutionInput {
                    evidence: Vec::new(),
                    ..crowded
                }),
            )
            .await
            .unwrap();
            assert_eq!(
                done.resolution.unwrap().outcome,
                TaskOutcome::NoActionNeeded
            );
            assert!(matches!(
                record_resolution(&pg, other, task.id, seed.assignee, &unknown).await,
                Err(ProjectTaskError::NotFound)
            ));
        }

        #[tokio::test]
        async fn a_correction_and_a_reopen_append_history_and_never_overwrite_it() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let document = filed_document(&pg, seed.project_id).await;
            let task = create(&pg, seed.project_id, seed.assignee, &task_input(None))
                .await
                .unwrap();
            transition(&pg, task.id, seed.assignee, TaskState::InProgress)
                .await
                .unwrap();
            transition_with_resolution(
                &pg,
                task.id,
                seed.assignee,
                TaskState::Done,
                Some(&filed(document)),
            )
            .await
            .unwrap();
            let correction = ResolutionInput {
                outcome: TaskOutcome::AlreadyDone,
                explanation: "Opposing counsel filed the stipulation first.".into(),
                evidence: Vec::new(),
            };
            let corrected =
                record_resolution(&pg, seed.project_id, task.id, seed.assignee, &correction)
                    .await
                    .unwrap();
            assert_eq!(
                corrected.resolution.unwrap().outcome,
                TaskOutcome::AlreadyDone
            );
            // Both quick steps were one check-off, so the Undo goes back to to do.
            let reopened = undo_done(&pg, task.id, seed.assignee).await.unwrap();
            assert_eq!(reopened.state, TaskState::Todo);
            assert_eq!(reopened.resolution, None);
            assert!(matches!(
                record_resolution(&pg, seed.project_id, task.id, seed.assignee, &correction).await,
                Err(ProjectTaskError::Invalid(_))
            ));
            let events = list_events(&pg, task.id).await.unwrap();
            let kinds: Vec<&str> = events
                .iter()
                .map(|event| event.event_kind.as_str())
                .collect();
            assert_eq!(
                kinds,
                [
                    "created",
                    "state_changed",
                    "state_changed",
                    "resolution_recorded",
                    "state_changed"
                ]
            );
            assert_eq!(events[2].after_state["resolution"]["outcome"], "completed");
            assert_eq!(
                events[3].before_state.as_ref().unwrap()["resolution"]["outcome"],
                "completed"
            );
            assert_eq!(
                events[3].after_state["resolution"]["outcome"],
                "already_done"
            );
            assert_eq!(
                events[4].before_state.as_ref().unwrap()["resolution"]["outcome"],
                "already_done"
            );
        }

        #[tokio::test]
        async fn every_mutation_appends_an_audited_event() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let actor = person(&pg, "Actor").await;
            let created = create(&pg, seed.project_id, actor, &task_input(None))
                .await
                .unwrap();
            assign(&pg, created.id, actor, Some(seed.assignee))
                .await
                .unwrap();
            transition(&pg, created.id, actor, TaskState::InProgress)
                .await
                .unwrap();

            let events = list_events(&pg, created.id).await.unwrap();
            let kinds: Vec<&str> = events
                .iter()
                .map(|event| event.event_kind.as_str())
                .collect();
            assert_eq!(kinds, ["created", "assignee_changed", "state_changed"]);
            assert!(
                events[0].before_state.is_none(),
                "creation has no prior state"
            );
            assert_eq!(
                events[0].actor_person_id, actor,
                "every event names its actor"
            );
            assert_eq!(
                events[1].before_state.as_ref().unwrap()["assignee_id"],
                serde_json::Value::Null
            );
            assert_eq!(
                events[1].after_state["assignee_id"],
                serde_json::json!(seed.assignee)
            );
            assert_eq!(
                events[2].before_state.as_ref().unwrap()["state"],
                serde_json::json!("todo")
            );
            assert_eq!(
                events[2].after_state["state"],
                serde_json::json!("in_progress")
            );

            // The database itself refuses a mutation that carries no audit
            // context, so the event log cannot be bypassed.
            let bypass = sqlx::query("UPDATE project_task SET title='Silent edit' WHERE id=$1")
                .bind(created.id)
                .execute(pg.pool())
                .await;
            assert!(bypass.is_err(), "an unaudited update must be refused");

            // The audit log itself is immutable.
            let event_id = events[0].id;
            let tamper = sqlx::query("DELETE FROM project_task_events WHERE id=$1")
                .bind(event_id)
                .execute(pg.pool())
                .await;
            assert!(tamper.is_err(), "audit events must be immutable");
        }
    }

    #[test]
    fn evidence_is_looked_up_among_the_records_of_its_own_kind() {
        use super::EvidenceKind;
        for (word, table) in [
            ("document", "FROM asset "),
            ("notation", "FROM notation "),
            ("deadline", "FROM project_deadlines "),
            ("communication", "FROM communication "),
        ] {
            let kind = EvidenceKind::parse(word).unwrap();
            assert!(kind.lookup().contains(table), "{word}");
            assert!(kind.lookup().contains("project_id=$2"), "{word}");
        }
        assert_eq!(EvidenceKind::parse("memo"), None);
    }
}
