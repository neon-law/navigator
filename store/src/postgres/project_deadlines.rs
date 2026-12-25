//! Transactional Deadline replay identity and calendar revisions.

use crate::project_deadlines::{
    Deadline, DeadlineError, STATUS_CANCELLED, STATUS_COMPLETE, STATUS_OPEN,
};
use chrono::DateTime;
use uuid::Uuid;

pub(crate) struct Normalized {
    pub(crate) title: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) due_at: String,
    pub(crate) due_on: Option<crate::project_deadlines::DueOn>,
    pub(crate) hearing: Option<crate::project_deadlines::Hearing>,
    pub(crate) effort_minutes: Option<i32>,
    pub(crate) filing: Option<crate::project_deadlines::FilingRecord>,
    pub(crate) authority_kind: String,
    pub(crate) authority: String,
    pub(crate) source: String,
    pub(crate) calendar_role: String,
    pub(crate) category: Option<String>,
    pub(crate) internal_lead_days: Option<i64>,
    pub(crate) client_lead_days: Option<i64>,
    pub(crate) replay_key: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) struct StoredDeadline<'a> {
    pub(crate) normalized: &'a Normalized,
    pub(crate) source_document_id: Option<Uuid>,
    pub(crate) owner_person_id: Option<Uuid>,
    pub(crate) status: &'a str,
    pub(crate) expected_status: Option<&'a str>,
    pub(crate) expected_updated_at: Option<&'a str>,
    pub(crate) inserted_at: &'a str,
}

fn same_schedule(row: &Deadline, stored: &StoredDeadline<'_>, same_due: bool) -> bool {
    let n = stored.normalized;
    same_due
        && row.due_on == n.due_on
        && row.hearing == n.hearing
        && row.authority_kind == n.authority_kind
        && row.authority == n.authority
        && row.source_document_id == stored.source_document_id
        && row.category == n.category
        && row.calendar_role == n.calendar_role
}

async fn default_effort(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    category: Option<&str>,
) -> Result<i32, DeadlineError> {
    use crate::postgres::matter::MatterAuthorityError as PgError;
    let Some(text) = category else {
        return Ok(0);
    };
    let configured = sqlx::query_scalar::<_, Option<i32>>(
        "SELECT (f.deadline_effort_defaults ->> $2)::integer FROM project p
         LEFT JOIN firm_calendar_settings f ON f.firm_id=p.firm_id WHERE p.id=$1",
    )
    .bind(project)
    .bind(text)
    .fetch_one(conn)
    .await
    .map_err(PgError::from)?;
    Ok(configured.unwrap_or_else(|| {
        text.parse::<model::project_deadlines::Category>().map_or(
            0,
            model::project_deadlines::Category::default_effort_minutes,
        )
    }))
}

fn same_payload(
    row: &Deadline,
    stored: &StoredDeadline<'_>,
    status: &str,
    same_due: bool,
    effort: i32,
) -> bool {
    let n = stored.normalized;
    same_schedule(row, stored, same_due)
        && row.effort_minutes == effort
        && row.filing == n.filing
        && row.title == n.title
        && row.description == n.description
        && row.source == n.source
        && row.internal_lead_days == n.internal_lead_days
        && row.client_lead_days == n.client_lead_days
        && row.replay_key == n.replay_key
        && row.owner_person_id == stored.owner_person_id
        && row.status == status
}

pub(crate) fn review_pending(
    old: Option<&Deadline>,
    stored: &StoredDeadline<'_>,
    same_due: bool,
    reviewed: bool,
) -> Result<bool, DeadlineError> {
    use model::project_deadlines::requires_court_review;
    if reviewed {
        return Ok(false);
    }
    let n = stored.normalized;
    let court = requires_court_review(&n.calendar_role, &n.authority_kind, n.category.as_deref());
    let Some(old) = old else {
        return Ok(court);
    };
    if !old.calendar_review_pending
        && !same_schedule(old, stored, same_due)
        && (court
            || requires_court_review(
                &old.calendar_role,
                &old.authority_kind,
                old.category.as_deref(),
            ))
    {
        return Err(DeadlineError::Invalid(
            "amend the existing court date through a Deadline Proposal".into(),
        ));
    }
    Ok(old.calendar_review_pending)
}

pub(crate) struct AppearanceSlot<'a> {
    pub start: DateTime<chrono::FixedOffset>,
    pub court_hearing: bool,
    pub details: Option<&'a model::project_deadlines::Hearing>,
}

struct Appointment {
    project_id: Uuid,
    title: String,
    due_at: DateTime<chrono::Utc>,
    owner_person_id: Option<Uuid>,
    court_hearing: bool,
    hearing: Option<sqlx::types::Json<model::project_deadlines::Hearing>>,
    regular_buffer: i32,
    hearing_policy: Option<sqlx::types::Json<model::project_deadlines::HearingPolicy>>,
}

impl<'row> sqlx::FromRow<'row, sqlx::postgres::PgRow> for Appointment {
    fn from_row(row: &'row sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            project_id: row.try_get("project_id")?,
            title: row.try_get("title")?,
            due_at: row.try_get("due_at")?,
            owner_person_id: row.try_get("owner_person_id")?,
            court_hearing: row.try_get("court_hearing")?,
            hearing: row.try_get("hearing")?,
            regular_buffer: row.try_get("regular_buffer")?,
            hearing_policy: row.try_get("hearing_policy")?,
        })
    }
}

type AppearanceWindow = (DateTime<chrono::FixedOffset>, DateTime<chrono::FixedOffset>);

impl Appointment {
    fn buffered_range(
        &self,
        end_of_business: chrono::NaiveTime,
    ) -> Result<Option<AppearanceWindow>, DeadlineError> {
        use model::project_deadlines::{Hearing, HearingPolicy, SchedulingPolicy};
        use sqlx::types::Json;

        let details = self.hearing.as_ref().map(|Json(value)| value);
        let row_policy = SchedulingPolicy::new(i64::from(self.regular_buffer), end_of_business)
            .map_err(|error| DeadlineError::Invalid(error.into()))?
            .with_hearing_policy(
                self.hearing_policy
                    .map_or_else(HearingPolicy::default, |Json(value)| value),
            );
        let start = self.due_at.fixed_offset();
        Ok(if self.court_hearing {
            row_policy.hearing(start, details)
        } else {
            row_policy.appearance(start, details.map_or(60, Hearing::minutes))
        })
    }
}

async fn check_appearance_conflicts(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    id: Uuid,
    stored: &StoredDeadline<'_>,
) -> Result<(), DeadlineError> {
    let n = stored.normalized;
    let category = n.category.as_deref().and_then(|value| value.parse().ok());
    if !model::project_deadlines::is_appearance(&n.calendar_role, category) {
        return Ok(());
    }
    let start = n
        .due_at
        .parse()
        .map_err(|_| DeadlineError::Invalid("invalid appearance start".into()))?;
    check_appearance_slot(
        conn,
        project,
        id,
        stored.owner_person_id,
        AppearanceSlot {
            start,
            court_hearing: model::project_deadlines::is_court_hearing(&n.calendar_role, category),
            details: n.hearing.as_ref(),
        },
    )
    .await
}

pub(crate) async fn check_appearance_slot(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    id: Uuid,
    owner: Option<Uuid>,
    slot: AppearanceSlot<'_>,
) -> Result<(), DeadlineError> {
    use crate::postgres::matter::MatterAuthorityError as PgError;
    use model::project_deadlines::{Hearing, HearingPolicy, SchedulingPolicy};
    use sqlx::types::Json;

    if let Some(owner) = owner {
        sqlx::query("SELECT pg_advisory_xact_lock(1312902740, hashtext($1::text))")
            .bind(owner)
            .execute(&mut *conn)
            .await
            .map_err(PgError::from)?;
    }
    let (buffer, settings, zone): (i32, Option<Json<HearingPolicy>>, Option<String>) = sqlx::query_as(
        "SELECT COALESCE(f.deadline_buffer_minutes, 15), f.hearing_policy, p.calendar_timezone
         FROM project p LEFT JOIN firm_calendar_settings f ON f.firm_id = p.firm_id WHERE p.id = $1",
    ).bind(project).fetch_one(&mut *conn).await.map_err(PgError::from)?;
    let settings = settings.map_or_else(HearingPolicy::default, |Json(policy)| policy);
    let policy = SchedulingPolicy::new(
        i64::from(buffer),
        SchedulingPolicy::default().end_of_business(),
    )
    .map_err(|error| DeadlineError::Invalid(error.into()))?
    .with_hearing_policy(settings);
    let interval = if slot.court_hearing {
        policy.hearing(slot.start, slot.details)
    } else {
        policy.appearance(slot.start, slot.details.map_or(60, Hearing::minutes))
    }
    .ok_or_else(|| {
        DeadlineError::Invalid("appearance is outside the supported calendar range".into())
    })?;
    let zone = zone
        .map_or(Ok(chrono_tz::America::New_York), |zone| zone.parse())
        .map_err(|_| DeadlineError::Invalid("invalid Project calendar time zone".into()))?;
    let day = slot.start.with_timezone(&zone).date_naive();
    let candidates = sqlx::query_as::<_, Appointment>(
        "SELECT d.project_id, COALESCE(d.title,d.id::text) AS title, d.due_at,
            d.owner_person_id, (COALESCE(d.category IN ('hearing','trial_day'), false)
                OR (d.calendar_role = 'hearing' AND d.category IS NULL)) AS court_hearing,
            d.hearing, COALESCE(f.deadline_buffer_minutes,15) AS regular_buffer, f.hearing_policy
         FROM project_deadlines d JOIN project p ON p.id=d.project_id
         LEFT JOIN firm_calendar_settings f ON f.firm_id=p.firm_id
         WHERE (d.project_id=$1 OR d.owner_person_id=$3) AND d.id<>$2
           AND d.status='open' AND NOT d.calendar_review_pending
           AND (d.calendar_role='hearing' OR d.category IN
                ('hearing','trial_day','deposition','conference','consult','call'))
           AND d.due_at < $5 + interval '2 days'
           AND d.due_at + make_interval(mins => COALESCE((d.hearing->>'duration_minutes')::integer,60))
                > $4 - interval '2 days'
         ORDER BY d.due_at, d.id",
    ).bind(project).bind(id).bind(owner).bind(interval.0).bind(interval.1)
     .fetch_all(conn).await.map_err(PgError::from)?;
    let mut conflicts = Vec::new();
    let mut hearings = Vec::new();
    for appointment in candidates {
        let text = || {
            if appointment.project_id == project {
                appointment.title.clone()
            } else {
                "another Project appointment".into()
            }
        };
        if slot.court_hearing
            && appointment.court_hearing
            && appointment.owner_person_id == owner
            && appointment.due_at.with_timezone(&zone).date_naive() == day
        {
            hearings.push(text());
        }
        let observed = appointment.buffered_range(policy.end_of_business())?;
        if observed.is_some_and(|(from, until)| from < interval.1 && until > interval.0) {
            conflicts.push(text());
        }
    }
    if !conflicts.is_empty() {
        return Err(DeadlineError::Invalid(format!(
            "appearance overlaps {}",
            conflicts.join(", ")
        )));
    }
    if hearings.len() >= usize::from(settings.daily_cap) {
        return Err(DeadlineError::Invalid(format!(
            "daily hearing cap of {} already reached on {day}: {}",
            settings.daily_cap,
            hearings.join(", ")
        )));
    }
    Ok(())
}

impl StoredDeadline<'_> {
    pub(crate) fn check_revision(&self, old: Option<&Deadline>) -> Result<(), DeadlineError> {
        if self
            .expected_updated_at
            .is_some_and(|expected| old.is_none_or(|row| row.updated_at != expected))
            || self
                .expected_status
                .is_some_and(|expected| old.is_none_or(|row| row.status != expected))
        {
            return Err(DeadlineError::Conflict);
        }
        Ok(())
    }
}

/// A Project lock serializes replay identity, lifecycle checks, and calendar revision.
pub(crate) async fn persist(
    pg: &crate::postgres::PostgresDb,
    requested_id: Uuid,
    project: Uuid,
    stored: &StoredDeadline<'_>,
    reviewed: bool,
    actor: Option<Uuid>,
) -> Result<Deadline, DeadlineError> {
    use crate::postgres::matter::MatterAuthorityError as PgError;
    let mut tx = pg.pool().begin().await.map_err(PgError::from)?;
    let result = persist_on(&mut tx, requested_id, project, stored, reviewed).await?;
    if actor.is_some() && result.category.as_deref() == Some("deposition") {
        if let Some(prep) = stored
            .normalized
            .hearing
            .as_ref()
            .and_then(|hearing| hearing.prep.as_deref())
        {
            persist_preparation(&mut tx, &result, prep, actor).await?;
        }
    }
    tx.commit().await.map_err(PgError::from)?;
    Ok(result)
}
/// Preparation is published atomically with its appearance. Retries retain the original child identity.
pub(crate) async fn persist_preparation(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    parent: &Deadline,
    prep: &[model::project_deadlines::PreparationDeadline],
    actor: Option<Uuid>,
) -> Result<(), DeadlineError> {
    use crate::postgres::matter::MatterAuthorityError as PgError;
    use crate::tasks::{NewProjectTask, ProjectTaskError};
    use sha2::{Digest, Sha256};

    if prep.is_empty() {
        return Ok(());
    }
    let actor = actor.ok_or_else(|| {
        DeadlineError::Invalid("a signed-in lawyer must confirm the preparation Tasks".into())
    })?;
    let assignee_id = sqlx::query_scalar(
        "SELECT person_id FROM person_project_role WHERE project_id=$1 AND person_id=$2
         AND NOT (participation = ANY($3))",
    )
    .bind(parent.project_id)
    .bind(parent.owner_person_id)
    .bind(crate::projects::PARTICIPATION_CLIENT_SIDE)
    .fetch_optional(&mut **tx)
    .await
    .map_err(PgError::from)?;
    let handoff = crate::task_handoffs::Handoff {
        responsible_role: "lawyer".into(),
        retry_on_release: None,
        communication_id: None,
        deadline_id: Some(parent.id),
        issue: None,
    };
    for (index, task) in prep.iter().enumerate() {
        let key = format!("preparation:{}:{index}", parent.id);
        let digest = Sha256::digest(key.as_bytes());
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        let id = uuid::Builder::from_custom_bytes(bytes).into_uuid();
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM project_task WHERE project_id=$1 AND id=$3)
             OR EXISTS(SELECT 1 FROM project_deadlines WHERE project_id=$1 AND replay_key=$2)",
        )
        .bind(parent.project_id)
        .bind(&key)
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(PgError::from)?;
        if exists {
            continue;
        }
        crate::tasks::insert_task_on(
            tx,
            id,
            parent.project_id,
            actor,
            &NewProjectTask {
                title: task.title.clone(),
                body: Some(format!("Estimated effort: {} minutes", task.effort_minutes)),
                assignee_id,
                due_on: Some(task.due_at.date_naive()),
                filing: None,
            },
            Some(&handoff),
        )
        .await
        .map_err(|error| match error {
            ProjectTaskError::Database(error) => DeadlineError::from(PgError::from(error)),
            other => DeadlineError::Invalid(other.to_string()),
        })?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
pub(crate) fn next_sequence(row: &Deadline) -> Result<i64, DeadlineError> {
    row.calendar_sequence
        .unwrap_or_else(|| {
            DateTime::parse_from_rfc3339(&row.updated_at).map_or(0, |time| time.timestamp().max(0))
        })
        .checked_add(1)
        .filter(|sequence| *sequence <= i64::from(i32::MAX))
        .ok_or_else(|| DeadlineError::Invalid("calendar revision is exhausted".into()))
}

pub(crate) async fn lock_project(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
) -> Result<(), DeadlineError> {
    sqlx::query("SELECT pg_advisory_xact_lock(1312902739, hashtext($1::text))")
        .bind(project)
        .execute(conn)
        .await
        .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
    Ok(())
}

pub(crate) async fn close_for_project(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    actor: Uuid,
    disposition: crate::projects::DeadlineClose,
    now: DateTime<chrono::Utc>,
) -> Result<(), sqlx::Error> {
    use crate::projects::DeadlineClose;
    sqlx::query(
        "SELECT set_config('navigator.actor', $1, true),
                set_config('navigator.change_source', 'project_close', true)",
    )
    .bind(actor.to_string())
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE project_deadlines SET status=$2, updated_at=$3,
             calendar_sequence=coalesce(calendar_sequence, greatest(floor(extract(epoch FROM updated_at))::bigint, 0)) + 1
         WHERE project_id=$1 AND status='open'",
    )
    .bind(project)
    .bind(match disposition {
        DeadlineClose::Cancel => STATUS_CANCELLED,
        DeadlineClose::Complete => STATUS_COMPLETE,
    })
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

async fn resolve_effort(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
    deadline: &Normalized,
    prior: Option<&Deadline>,
    reviewed: bool,
) -> Result<(i32, Option<crate::project_deadlines::EffortSource>), DeadlineError> {
    use crate::project_deadlines::EffortSource;
    let (minutes, source) = match (deadline.effort_minutes, prior) {
        (Some(minutes), _) => (
            minutes,
            Some(if reviewed {
                EffortSource::Reviewed
            } else {
                EffortSource::Entered
            }),
        ),
        (None, Some(row)) => (row.effort_minutes, row.effort_source),
        (None, None) => (
            default_effort(conn, project, deadline.category.as_deref()).await?,
            Some(EffortSource::CategoryDefault),
        ),
    };
    if minutes < 0 {
        return Err(DeadlineError::Invalid(
            "effort minutes must be nonnegative".into(),
        ));
    }
    Ok((minutes, source))
}

async fn require_open_project(
    conn: &mut sqlx::PgConnection,
    project: Uuid,
) -> Result<(), DeadlineError> {
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM project WHERE id=$1")
        .bind(project)
        .fetch_optional(conn)
        .await
        .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
    if status.as_deref().is_some_and(|status| status != "open") {
        return Err(DeadlineError::Invalid(
            "Deadlines can only be opened on an open Project.".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn persist_on(
    conn: &mut sqlx::PgConnection,
    requested_id: Uuid,
    project: Uuid,
    stored: &StoredDeadline<'_>,
    reviewed: bool,
) -> Result<Deadline, DeadlineError> {
    use crate::postgres::matter::{self, MatterAuthorityError as PgError};
    let n = stored.normalized;
    lock_project(conn, project).await?;
    let old: Option<(serde_json::Value, bool)> = sqlx::query_as("SELECT to_jsonb(d), d.due_at IS NOT DISTINCT FROM $4::timestamptz FROM project_deadlines d WHERE project_id=$1 AND (id=$2 OR ($3::text IS NOT NULL AND replay_key=$3)) ORDER BY id LIMIT 1 FOR UPDATE")
        .bind(project).bind(requested_id).bind(&n.replay_key).bind(&n.due_at)
        .fetch_optional(&mut *conn).await.map_err(PgError::from)?;
    let (old, same_due) = old.map_or((None, false), |(row, same_due)| (Some(row), same_due));
    // An attorney's own edit (`reviewed`) still reaches a Deadline a Task disposition closed (Rule 1).
    if !reviewed
        && stored.status != STATUS_CANCELLED
        && old
            .as_ref()
            .is_some_and(|row| !row["task_disposition"].is_null())
    {
        return Err(DeadlineError::Invalid(
            "a reviewed Task disposition has closed this Deadline".into(),
        ));
    }
    let old: Option<Deadline> = old
        .map(serde_json::from_value)
        .transpose()
        .map_err(PgError::from)?;
    let pending = review_pending(old.as_ref(), stored, same_due, reviewed)?;
    stored.check_revision(old.as_ref())?;
    if stored.expected_status.is_none()
        && old
            .as_ref()
            .is_some_and(|row| row.status == STATUS_CANCELLED)
    {
        return Err(DeadlineError::Invalid(
            "cancelled deadline must be reopened before replay".into(),
        ));
    }
    let status = if stored.expected_status.is_none() {
        old.as_ref()
            .map_or(stored.status, |row| row.status.as_str())
    } else {
        stored.status
    };
    if status == STATUS_OPEN && old.as_ref().is_none_or(|row| row.status != STATUS_OPEN) {
        require_open_project(conn, project).await?;
    }
    let (effort, effort_source) = resolve_effort(conn, project, n, old.as_ref(), reviewed).await?;
    // Identical retries do not create another calendar notification revision.
    if let Some(existing) = old.as_ref().filter(|row| {
        row.calendar_review_pending == pending
            && row.effort_source == effort_source
            && same_payload(row, stored, status, same_due, effort)
    }) {
        return Ok(existing.clone());
    }
    // The court sets a hearing; a lawyer's own write records it even when it overlaps another appearance or passes the
    // daily hearing cap. Automated writes keep the check.
    if !pending
        && !reviewed
        && status == "open"
        && old.as_ref().is_none_or(|row| {
            row.calendar_review_pending
                || row.status != "open"
                || !same_due
                || row.hearing != n.hearing
                || row.category != n.category
                || row.calendar_role != n.calendar_role
                || row.owner_person_id != stored.owner_person_id
        })
    {
        let id = old.as_ref().map_or(requested_id, |row| row.id);
        check_appearance_conflicts(conn, project, id, stored).await?;
    }
    let sequence = old.as_ref().map(next_sequence).transpose()?.unwrap_or(0);
    let id = old.as_ref().map_or(requested_id, |row| row.id);
    let inserted = old
        .as_ref()
        .map_or(stored.inserted_at, |row| row.inserted_at.as_str());
    let mut row = serde_json::json!({
        "id": id, "calendar_review_pending":pending, "project_id": project, "title": n.title, "description": n.description,
        "due_at": n.due_at,  "authority_kind": n.authority_kind, "authority": n.authority,
        "source": n.source, "source_document_id": stored.source_document_id,
        "owner_person_id": stored.owner_person_id, "status": status, "calendar_role": n.calendar_role,
        "category": n.category, "effort_minutes": effort, "effort_source": effort_source,
        "internal_lead_days": n.internal_lead_days,
        "client_lead_days": n.client_lead_days, "replay_key": n.replay_key,
        "calendar_sequence": sequence, "inserted_at": inserted, "updated_at": chrono::Utc::now(),
    });
    if let Some(date) = &n.due_on {
        row["due_on"] = serde_json::json!(date);
    }
    if let Some(hearing) = &n.hearing {
        row["hearing"] = serde_json::json!(hearing);
    }
    if let Some(filing) = &n.filing {
        row["filing"] = serde_json::json!(filing);
    }
    let result = matter::upsert_on(&mut *conn, "project_deadlines", row).await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::{persist, Normalized, StoredDeadline};
    use crate::postgres::fixtures::{connect, fresh_schema};
    use crate::project_deadlines::DeadlineError;
    use chrono::DateTime;
    use model::project_deadlines::{
        Appearance, DeponentRole, EffortSource, Hearing, PreparationDeadline, TakenBy,
    };
    use uuid::Uuid;

    fn normalized(
        due_at: &str,
        category: Option<&str>,
        effort: Option<i32>,
        hearing: Option<Hearing>,
    ) -> Normalized {
        Normalized {
            title: Some("Synthetic deadline".into()),
            description: None,
            due_at: due_at.into(),
            due_on: None,
            hearing,
            effort_minutes: effort,
            filing: None,
            authority_kind: "internal".into(),
            authority: "Synthetic checklist".into(),
            source: "lawyer".into(),
            calendar_role: "firm".into(),
            category: category.map(str::to_string),
            internal_lead_days: None,
            client_lead_days: None,
            replay_key: None,
        }
    }

    fn stored(normalized: &Normalized, owner: Option<Uuid>) -> StoredDeadline<'_> {
        StoredDeadline {
            normalized,
            source_document_id: None,
            owner_person_id: owner,
            status: "open",
            expected_status: None,
            expected_updated_at: None,
            inserted_at: "2026-11-01T00:00:00+00:00",
        }
    }

    async fn project(pg: &crate::postgres::PostgresDb) -> (Uuid, Uuid) {
        let firm: Uuid = sqlx::query_scalar(
            "INSERT INTO firm (id, name, slug, status) VALUES ($1, 'Synthetic Deadline Firm', $2, 'active') RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(format!("dl-{}", Uuid::now_v7().simple()))
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let jurisdiction: Uuid = sqlx::query_scalar(
            "INSERT INTO jurisdiction (name, code, jurisdiction_type) VALUES ('Deadline State', 'DS', 'state') RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let entity_type: Uuid = sqlx::query_scalar(
            "INSERT INTO entity_type (name) VALUES ('Deadline Entity Type') RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let entity: Uuid = sqlx::query_scalar(
            "INSERT INTO entity (name, entity_type_id, jurisdiction_id) VALUES ('Deadline Entity', $1, $2) RETURNING id",
        )
        .bind(entity_type)
        .bind(jurisdiction)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let project: Uuid = sqlx::query_scalar(
            "INSERT INTO project (code, name, status, entity_id, firm_id) VALUES ($1, 'Deadline Matter', 'open', $2, $3) RETURNING id",
        )
        .bind(format!("deadline-{}", Uuid::now_v7().simple()))
        .bind(entity)
        .bind(firm)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO firm_calendar_settings (firm_id, deadline_effort_defaults) VALUES ($1, '{\"discovery\": 45}')",
        )
        .bind(firm)
        .execute(pg.pool())
        .await
        .unwrap();
        (project, firm)
    }

    #[tokio::test]
    async fn a_lawyer_records_court_hearings_past_the_buffer_and_daily_cap() {
        crate::test_support::with_required_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (project_id, firm) = project(&pg).await;
            let owner = Uuid::now_v7();
            sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Attorney',$2,'lawyer')")
                .bind(owner).bind(format!("{owner}@example.test")).execute(pg.pool()).await.unwrap();
            let policy = model::project_deadlines::HearingPolicy {
                daily_cap: 2,
                ..Default::default()
            };
            sqlx::query("UPDATE firm_calendar_settings SET hearing_policy=$2 WHERE firm_id=$1")
                .bind(firm)
                .bind(sqlx::types::Json(policy))
                .execute(pg.pool())
                .await
                .unwrap();
            let hearing = |time, title: &str| {
                let mut row = normalized(
                    time,
                    Some("hearing"),
                    None,
                    Some(Hearing {
                        duration_minutes: std::num::NonZeroU32::new(15),
                        attendance: Some(model::project_deadlines::HearingAttendance {
                            remote_allowed: Some(true),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                );
                row.title = Some(title.into());
                row
            };
            let publish = async |value: &Normalized, lawyer: bool| {
                let mut tx = pg.pool().begin().await.unwrap();
                let row = super::persist_on(
                    &mut tx, Uuid::now_v7(), project_id, &stored(value, Some(owner)), lawyer,
                ).await?;
                tx.commit().await.unwrap();
                Ok::<_, DeadlineError>(row)
            };
            let first = hearing("2026-12-03T10:00:00-05:00", "Synthetic first hearing");
            publish(&first, true).await.unwrap();
            // The court sets a hearing; a lawyer's own write records it over an overlap and past the daily cap.
            let overlap = hearing("2026-12-03T10:20:00-05:00", "Synthetic overlapping hearing");
            publish(&overlap, true).await.unwrap();
            let third = hearing("2026-12-03T14:00:00-05:00", "Synthetic third hearing");
            publish(&third, true).await.unwrap();
            // An automated write of an appearance in the buffered slot is still refused.
            let mut consult = hearing("2026-12-03T10:40:00-05:00", "Synthetic consult");
            consult.category = Some("consult".into());
            consult.hearing = None;
            let error = publish(&consult, false).await.unwrap_err();
            assert!(error.to_string().contains("overlaps Synthetic first hearing"), "{error}");
        }).await;
    }

    #[tokio::test]
    async fn an_automated_appearance_respects_the_owners_other_projects_and_the_daily_cap() {
        crate::test_support::with_required_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (project_id, firm) = project(&pg).await;
            let owner = Uuid::now_v7();
            sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Attorney',$2,'lawyer')")
                .bind(owner).bind(format!("{owner}@example.test")).execute(pg.pool()).await.unwrap();
            let policy = model::project_deadlines::HearingPolicy {
                daily_cap: 1,
                ..Default::default()
            };
            sqlx::query("UPDATE firm_calendar_settings SET hearing_policy=$2 WHERE firm_id=$1")
                .bind(firm)
                .bind(sqlx::types::Json(policy))
                .execute(pg.pool())
                .await
                .unwrap();
            let other: Uuid = sqlx::query_scalar(
                "INSERT INTO project (code, name, status, entity_id, firm_id)
                 SELECT $2, 'Other Deadline Matter', 'open', entity_id, firm_id FROM project WHERE id=$1 RETURNING id",
            )
            .bind(project_id)
            .bind(format!("deadline-other-{}", Uuid::now_v7().simple()))
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let hearing = |time, title: &str| {
                let details = Hearing {
                    duration_minutes: std::num::NonZeroU32::new(15),
                    ..Default::default()
                };
                let mut row = normalized(time, Some("hearing"), None, Some(details));
                row.title = Some(title.into());
                row
            };
            let publish = async |project: Uuid, value: &Normalized, lawyer: bool| {
                let mut tx = pg.pool().begin().await.unwrap();
                let row = super::persist_on(
                    &mut tx, Uuid::now_v7(), project, &stored(value, Some(owner)), lawyer,
                ).await?;
                tx.commit().await.unwrap();
                Ok::<_, DeadlineError>(row)
            };
            let elsewhere = hearing("2026-12-03T10:00:00-05:00", "Synthetic hearing elsewhere");
            publish(other, &elsewhere, true).await.unwrap();

            // The other Project's title stays private to that Project.
            let mut consult = hearing("2026-12-03T10:05:00-05:00", "Synthetic consult");
            consult.category = Some("consult".into());
            consult.hearing = None;
            let overlap = publish(project_id, &consult, false).await.unwrap_err();
            assert!(overlap.to_string().contains("overlaps another Project appointment"), "{overlap}");

            // A proposed hearing later that day is checked against the owner's cap before review.
            let slot_start = DateTime::parse_from_rfc3339("2026-12-03T15:00:00-05:00").unwrap();
            let slot = super::AppearanceSlot {
                start: slot_start,
                court_hearing: true,
                details: None,
            };
            let mut conn = pg.pool().acquire().await.unwrap();
            let capped = super::check_appearance_slot(&mut conn, project_id, Uuid::now_v7(), Some(owner), slot)
                .await
                .unwrap_err();
            assert!(capped.to_string().contains("daily hearing cap of 1 already reached on 2026-12-03"), "{capped}");
            let mut check = async |start: DateTime<chrono::FixedOffset>| {
                let slot = super::AppearanceSlot { start, court_hearing: true, details: None };
                super::check_appearance_slot(&mut conn, project_id, Uuid::now_v7(), None, slot)
                    .await
                    .unwrap_err()
                    .to_string()
            };
            let last = chrono::DateTime::<chrono::Utc>::MAX_UTC.fixed_offset();
            assert!(check(last).await.contains("supported calendar range"));
            sqlx::query("UPDATE project SET calendar_timezone='Sample/Nowhere'")
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(check(slot_start).await.contains("time zone"));
        }).await;
    }

    /// A buffer outside the policy's range stops the booking. A guessed one could hide a conflict.
    #[tokio::test]
    async fn an_appearance_is_not_booked_under_an_unreadable_buffer() {
        crate::test_support::with_required_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (here, firm) = project(&pg).await;
            let other_firm: Uuid = sqlx::query_scalar(
                "INSERT INTO firm (name,slug,status) VALUES ('Second Deadline Firm','dl-second','active') RETURNING id",
            )
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let there: Uuid = sqlx::query_scalar(
                "INSERT INTO project (code,name,status,entity_id,firm_id)
                 SELECT 'deadline-second','Second Matter','open',entity_id,$2 FROM project WHERE id=$1 RETURNING id",
            )
            .bind(here)
            .bind(other_firm)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let owner: Uuid = sqlx::query_scalar(
                "INSERT INTO person (name,email,role) VALUES ('Synthetic Attorney','attorney@example.test','lawyer') RETURNING id",
            )
            .fetch_one(pg.pool())
            .await
            .unwrap();
            sqlx::raw_sql(
                "DO $$ DECLARE c text; BEGIN FOR c IN SELECT conname FROM pg_constraint \
                 WHERE conrelid='firm_calendar_settings'::regclass AND contype='c' \
                 LOOP EXECUTE format('ALTER TABLE firm_calendar_settings DROP CONSTRAINT %I', c); END LOOP; END $$",
            )
            .execute(pg.pool())
            .await
            .unwrap();
            let details = Hearing {
                duration_minutes: std::num::NonZeroU32::new(15),
                ..Default::default()
            };
            let value = normalized("2026-12-03T10:00:00-05:00", Some("hearing"), None, Some(details));
            let mut tx = pg.pool().begin().await.unwrap();
            super::persist_on(&mut tx, Uuid::now_v7(), there, &stored(&value, Some(owner)), true)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            let start = DateTime::parse_from_rfc3339("2026-12-03T15:00:00-05:00").unwrap();
            let slot = || super::AppearanceSlot { start, court_hearing: true, details: None };
            let mut conn = pg.pool().acquire().await.unwrap();
            super::check_appearance_slot(&mut conn, here, Uuid::now_v7(), Some(owner), slot())
                .await
                .unwrap();
            for unreadable in [other_firm, firm] {
                sqlx::query(
                    "INSERT INTO firm_calendar_settings (firm_id,deadline_buffer_minutes) VALUES ($1,1)
                     ON CONFLICT (firm_id) DO UPDATE SET deadline_buffer_minutes=1",
                )
                .bind(unreadable)
                .execute(pg.pool())
                .await
                .unwrap();
                let refused =
                    super::check_appearance_slot(&mut conn, here, Uuid::now_v7(), Some(owner), slot())
                        .await
                        .unwrap_err();
                assert!(refused.to_string().contains("deadline buffer must be between"), "{refused}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_lawyer_cancels_and_reopens_a_trial_day() {
        crate::test_support::with_required_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (project_id, _) = project(&pg).await;
            let mut trial = normalized(
                "2030-07-16T10:00:00-04:00",
                Some("trial_day"),
                None,
                Some(Hearing {
                    appearance: Some(Appearance::TrialDay {
                        additional_starts: Vec::new(),
                        day: Some(model::project_deadlines::TrialDay {
                            series_id: Uuid::now_v7(),
                            number: 1,
                            total: 1,
                        }),
                        cancel: false,
                    }),
                    duration_minutes: std::num::NonZeroU32::new(360),
                    location: Some("Synthetic courtroom".into()),
                    ..Hearing::default()
                }),
            );
            trial.authority_kind = "court_order".into();
            trial.calendar_role = "hearing".into();
            let row = persist(
                &pg,
                Uuid::now_v7(),
                project_id,
                &stored(&trial, None),
                true,
                None,
            )
            .await
            .unwrap();
            let store = crate::application_store::ApplicationStore::uninitialized();
            let cancelled = crate::project_deadlines::cancel(&store, project_id, row.id)
                .await
                .unwrap();
            assert_eq!(cancelled.status, "cancelled");
            let reopened = crate::project_deadlines::reopen(&store, project_id, row.id)
                .await
                .unwrap();
            assert_eq!(reopened.status, "open");
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn preparation_effort_defaults_and_revision_edges_follow_the_stored_row() {
        let (options, database) = fresh_schema().await;
        let pg = connect(&options, &database).await;
        let (project_id, _) = project(&pg).await;
        let start = "2026-11-02T17:00:00+00:00";
        let hearing = Hearing {
            timezone: None,
            duration_minutes: Some(std::num::NonZeroU32::new(60).unwrap()),
            location: Some("Remote".into()),
            attendance: None,
            appearance: Some(Appearance::Deposition {
                deponent_role: DeponentRole::Party,
                taken_by: TakenBy::Firm,
            }),
            prep: Some(vec![PreparationDeadline {
                title: " Outline ".into(),
                due_at: DateTime::parse_from_rfc3339("2026-10-20T17:00:00Z").unwrap(),
                effort_minutes: 30,
            }]),
        };
        let deposition = normalized(start, Some("deposition"), Some(15), Some(hearing));
        let owner: Uuid = sqlx::query_scalar(
            "INSERT INTO person (id, name, email, role) VALUES ($1, 'Synthetic Owner', $2, 'lawyer') RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(format!("owner-{}@example.com", Uuid::new_v4().simple()))
        .fetch_one(pg.pool())
        .await
        .unwrap();
        sqlx::query("INSERT INTO person_project_role(person_id,project_id,participation) VALUES ($1,$2,'lawyer')")
            .bind(owner)
            .bind(project_id)
            .execute(pg.pool())
            .await
            .unwrap();
        let mut row = stored(&deposition, Some(owner));
        let created = persist(&pg, Uuid::now_v7(), project_id, &row, false, Some(owner))
            .await
            .unwrap();
        assert_eq!(created.calendar_sequence, Some(0));
        let prep = crate::tasks::list_for_project(&pg, project_id)
            .await
            .unwrap();
        assert_eq!(prep.len(), 1);
        assert_eq!(prep[0].title, "Outline");
        assert_eq!(prep[0].due_on.unwrap().to_string(), "2026-10-20");
        assert_eq!(prep[0].deadline_id, Some(created.id));
        assert_eq!(prep[0].assignee_id, Some(owner));
        assert_eq!(
            prep[0].body.as_deref(),
            Some("Estimated effort: 30 minutes")
        );
        let audit = crate::tasks::list_events(&pg, prep[0].id).await.unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].actor_person_id, owner);

        // A preparation Task nobody can own, name, or store is refused.
        let outline = |title: String| PreparationDeadline {
            title,
            due_at: DateTime::parse_from_rfc3339("2026-10-21T17:00:00Z").unwrap(),
            effort_minutes: 30,
        };
        let mut unprepared = created.clone();
        unprepared.id = Uuid::now_v7();
        let prepare = async |title: String, actor| {
            let mut tx = pg.pool().begin().await.unwrap();
            super::persist_preparation(&mut tx, &unprepared, &[outline(title)], actor)
                .await
                .unwrap_err()
        };
        let unsigned = prepare("Exhibits".into(), None).await;
        assert!(unsigned.to_string().contains("signed-in lawyer"));
        let unnamed = prepare("x".repeat(301), Some(owner)).await;
        assert!(matches!(unnamed, DeadlineError::Invalid(_)));
        crate::test_support::refuse_writes(&pg, "project_task").await;
        let unstored = prepare("Exhibits".into(), Some(owner)).await;
        assert!(matches!(unstored, DeadlineError::Postgres(_)));
        crate::test_support::accept_writes(&pg, "project_task").await;
        assert_eq!(
            crate::tasks::list_for_project(&pg, project_id)
                .await
                .unwrap()
                .len(),
            1
        );
        let replayed = persist(&pg, created.id, project_id, &row, false, Some(owner))
            .await
            .unwrap();
        assert_eq!(replayed.calendar_sequence, Some(0));
        let unchanged = persist(&pg, created.id, project_id, &row, false, None)
            .await
            .unwrap();
        assert_eq!(unchanged, created);
        assert_eq!(
            crate::tasks::list_for_project(&pg, project_id)
                .await
                .unwrap(),
            prep
        );
        let mut unprepared = deposition.hearing.clone().unwrap();
        unprepared.prep = None;
        let later = "2026-11-09T17:00:00+00:00";
        let bare = normalized(later, Some("deposition"), Some(15), Some(unprepared));
        let bare = stored(&bare, Some(owner));
        persist(&pg, Uuid::now_v7(), project_id, &bare, false, Some(owner))
            .await
            .unwrap();
        let tasks = crate::tasks::list_for_project(&pg, project_id).await;
        assert_eq!(tasks.unwrap(), prep);
        let prep_dates: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM project_deadlines WHERE project_id=$1 AND source='appearance_preparation'",
        )
        .bind(project_id)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        assert_eq!(prep_dates, 0);

        let negative = normalized(start, Some("internal"), Some(-1), None);
        let negative_row = stored(&negative, None);
        assert_eq!(
            persist(&pg, Uuid::now_v7(), project_id, &negative_row, false, None)
                .await
                .unwrap_err()
                .to_string(),
            "effort minutes must be nonnegative"
        );
        let discovery = normalized("2026-11-03T17:00:00+00:00", Some("discovery"), None, None);
        let discovery_row = stored(&discovery, None);
        let discovered = persist(&pg, Uuid::now_v7(), project_id, &discovery_row, false, None)
            .await
            .unwrap();
        assert_eq!(discovered.effort_minutes, 45);
        assert_eq!(
            discovered.effort_source,
            Some(EffortSource::CategoryDefault)
        );
        let explicit = normalized(
            "2026-11-03T17:00:00+00:00",
            Some("discovery"),
            Some(45),
            None,
        );
        let entered = persist(
            &pg,
            discovered.id,
            project_id,
            &stored(&explicit, None),
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(entered.effort_source, Some(EffortSource::Entered));
        let reviewed = persist(
            &pg,
            entered.id,
            project_id,
            &stored(&explicit, None),
            true,
            None,
        )
        .await
        .unwrap();
        assert_eq!(reviewed.effort_source, Some(EffortSource::Reviewed));
        let preserved = persist(&pg, reviewed.id, project_id, &discovery_row, false, None)
            .await
            .unwrap();
        assert_eq!(preserved.effort_minutes, 45);
        assert_eq!(preserved.effort_source, Some(EffortSource::Reviewed));
        let blank_input = normalized("2026-11-04T17:00:00+00:00", None, None, None);
        let blank_row = stored(&blank_input, None);
        let blank = persist(&pg, Uuid::now_v7(), project_id, &blank_row, false, None)
            .await
            .unwrap();
        assert_eq!(blank.effort_minutes, 0);
        let unknown = normalized("2026-11-05T17:00:00+00:00", Some("nope"), None, None);
        let unknown_row = stored(&unknown, None);
        assert!(matches!(
            persist(&pg, Uuid::now_v7(), project_id, &unknown_row, false, None).await,
            Err(DeadlineError::Postgres(_))
        ));

        sqlx::query("UPDATE project_deadlines SET status='cancelled' WHERE id=$1")
            .bind(blank.id)
            .execute(pg.pool())
            .await
            .unwrap();
        let reopened = blank_normalized();
        let reopened_row = stored(&reopened, None);
        assert!(
            persist(&pg, blank.id, project_id, &reopened_row, false, None)
                .await
                .unwrap_err()
                .to_string()
                .contains("reopened")
        );

        sqlx::query("UPDATE project_deadlines SET calendar_sequence=NULL WHERE id=$1")
            .bind(discovered.id)
            .execute(pg.pool())
            .await
            .unwrap();
        let mut renamed = discovery;
        renamed.title = Some("Discovery moved".into());
        let sequenced = {
            let renamed_row = stored(&renamed, None);
            persist(&pg, discovered.id, project_id, &renamed_row, false, None)
                .await
                .unwrap()
        };
        let sequence = sequenced.calendar_sequence.unwrap();
        assert!(sequence > 1_700_000_000, "{sequence}");
        sqlx::query("UPDATE project_deadlines SET calendar_sequence=2147483647 WHERE id=$1")
            .bind(discovered.id)
            .execute(pg.pool())
            .await
            .unwrap();
        renamed.title = Some("Discovery exhausted".into());
        let exhausted_row = stored(&renamed, None);
        assert_eq!(
            persist(&pg, discovered.id, project_id, &exhausted_row, false, None)
                .await
                .unwrap_err()
                .to_string(),
            "calendar revision is exhausted"
        );
        row.expected_updated_at = Some("2000-01-01T00:00:00+00:00");
        assert!(matches!(
            persist(&pg, created.id, project_id, &row, false, Some(owner)).await,
            Err(DeadlineError::Conflict)
        ));
        row.expected_updated_at = None;
        row.expected_status = Some("open");
        assert!(matches!(
            persist(&pg, Uuid::now_v7(), project_id, &row, false, Some(owner)).await,
            Err(DeadlineError::Conflict)
        ));

        let unparsed = normalized("2026-11-02 17:00:00+00", Some("call"), None, None);
        let unparsed_row = stored(&unparsed, Some(owner));
        assert_eq!(
            persist(&pg, Uuid::now_v7(), project_id, &unparsed_row, false, None)
                .await
                .unwrap_err()
                .to_string(),
            "invalid appearance start"
        );
        for (due_at, title) in [
            ("2028-07-12T17:00:00+00:00", "First call"),
            ("2028-07-12T19:30:00+00:00", "Second call"),
        ] {
            let mut call = normalized(due_at, Some("call"), Some(0), None);
            call.title = Some(title.into());
            let call_row = stored(&call, Some(owner));
            persist(&pg, Uuid::now_v7(), project_id, &call_row, false, None)
                .await
                .unwrap();
        }
        let mut middle = normalized("2028-07-12T18:20:00+00:00", Some("call"), Some(0), None);
        middle.title = Some("Overlapping call".into());
        let middle_row = stored(&middle, Some(owner));
        let overlap = persist(&pg, Uuid::now_v7(), project_id, &middle_row, false, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(overlap.contains("First call"), "{overlap}");
        assert!(overlap.contains("Second call"), "{overlap}");
        assert!(overlap.contains(','));
    }

    fn blank_normalized() -> Normalized {
        normalized("2026-11-04T17:00:00+00:00", None, None, None)
    }
}
