//! PostgreSQL holds immutable court-date drafts. A lawyer's decision queues the approved revision.
mod labels;
mod receipts;
use crate::postgres::PostgresDb;
use crate::project_deadlines::DeadlineError;
pub use labels::{available_evidence, source_labels, SourceLabels};
pub use model::deadline_proposals::{Decision, Draft, Kind, Proposal, Role, Status};
pub use receipts::{evidence_receipt, SourceReceipt, VerifiedForgejo};
use sqlx::{PgConnection, Row};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("court-date proposal not found")]
    NotFound,
    #[error("the draft or decision has changed")]
    Conflict,
    #[error("confirmation requires a participating lawyer")]
    Forbidden,
    #[error("court-date storage unavailable")]
    Database(#[from] sqlx::Error),
    #[error("stored proposal is unreadable")]
    Record(#[from] serde_json::Error),
    #[error(transparent)]
    Deadline(#[from] DeadlineError),
}

/// Whether `person` may read the Project's court-date review queue: a
/// lawyer-tier Firm-side participant, or a Clerk the Project admits.
///
/// # Errors
///
/// The participation read failed.
pub async fn may_review(
    application_store: &crate::application_store::ApplicationStore,
    role: crate::persons::Role,
    person: Uuid,
    project: Uuid,
) -> Result<bool, String> {
    if role.is_lawyer_tier() {
        crate::projects::has_firm_participation(application_store, person, project)
            .await
            .map_err(|e| e.to_string())
    } else if role.is_clerk() {
        crate::access::can_see_project_as_clerk(application_store, Some(person), role, project)
            .await
    } else {
        Ok(false)
    }
}

fn decode(row: &sqlx::postgres::PgRow) -> Result<Proposal, Error> {
    let value: serde_json::Value = row.try_get("draft")?;
    let status = serde_json::from_value(serde_json::Value::String(row.try_get("status")?))?;
    Ok(Proposal {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        revision: row.try_get("revision")?,
        draft: serde_json::from_value(value)?,
        status,
        deadline_id: row.try_get("deadline_id")?,
        reviewer_id: row.try_get("reviewer_id")?,
        reviewed_at: row.try_get("reviewed_at")?,
        reason: row.try_get("reason")?,
    })
}

async fn latest(
    conn: &mut PgConnection,
    project: Uuid,
    id: Uuid,
) -> Result<Option<Proposal>, Error> {
    sqlx::query(
        "SELECT *
         FROM deadline_proposal
         WHERE project_id=$1
         AND id=$2
         ORDER BY revision DESC
         LIMIT 1",
    )
    .bind(project)
    .bind(id)
    .fetch_optional(conn)
    .await?
    .as_ref()
    .map(decode)
    .transpose()
}

// Serialize competing edits, publication, and the Deadline commands on this Project.
pub(crate) async fn lock(conn: &mut PgConnection, project: Uuid) -> Result<(), Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(1312902739,hashtext($1::text))")
        .bind(project)
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn stage_reported(
    conn: &mut PgConnection,
    project: Uuid,
    at: chrono::DateTime<chrono::FixedOffset>,
    zone: chrono_tz::Tz,
) -> Result<Uuid, Error> {
    let id = Uuid::now_v7();
    let draft = Draft {
        kind: model::deadline_proposals::Kind::Reported,
        title: "Next hearing stated in court".into(),
        timezone: zone,
        due_on: None,
        due_at: Some(at),
        cutoff: None,
        category: Some(model::project_deadlines::Category::Hearing),
        calendar_role: Some(model::project_deadlines::CalendarRole::Hearing),
        hearing: None,
        calculation: None,
        invitation_uid: None,
        internal_target_id: None,
        evidence: Vec::new(),
    };
    insert(conn, project, id, 1, None, &draft, &[]).await?;
    Ok(id)
}

/// An omitted zone is frozen to the original revision on replay and to the reviewed draft on correction.
pub async fn resolve_draft(
    pg: &PostgresDb,
    db: &crate::application_store::ApplicationStore,
    project: Uuid,
    id: Uuid,
    revision: Option<i64>,
    input: model::deadline_proposals::DraftInput,
) -> Result<Draft, Error> {
    let timezone = if let Some(zone) = input.timezone {
        zone
    } else {
        let saved = sqlx::query_scalar::<_, String>(
            "SELECT draft->>'timezone'
         FROM deadline_proposal
         WHERE project_id=$1
         AND id=$2
         AND revision=$3",
        )
        .bind(project)
        .bind(id)
        .bind(revision.unwrap_or(1))
        .fetch_optional(pg.pool())
        .await?;
        match saved {
            Some(zone) => zone
                .parse()
                .map_err(|_| Error::Invalid("invalid saved proposal timezone"))?,
            None if revision.is_some() => return Err(Error::Conflict),
            None => {
                let row = crate::projects::find_by_id(db, project)
                    .await
                    .map_err(DeadlineError::from)?
                    .ok_or(Error::NotFound)?;
                crate::projects::calendar_timezone(db, &row)
                    .await
                    .map_err(DeadlineError::from)?
            }
        }
    };
    let draft = input.with_timezone(timezone);
    draft.validate().map_err(Error::Invalid)?;
    Ok(draft)
}
pub async fn get(pg: &PostgresDb, project: Uuid, id: Uuid) -> Result<Option<Proposal>, Error> {
    latest(&mut *pg.pool().acquire().await?, project, id).await
}
pub async fn get_revision(
    pg: &PostgresDb,
    project: Uuid,
    id: Uuid,
    revision: i64,
) -> Result<Option<Proposal>, Error> {
    sqlx::query("SELECT * FROM deadline_proposal WHERE project_id=$1 AND id=$2 AND revision=$3")
        .bind(project)
        .bind(id)
        .bind(revision)
        .fetch_optional(pg.pool())
        .await?
        .as_ref()
        .map(decode)
        .transpose()
}
pub async fn list(pg: &PostgresDb, project: Uuid) -> Result<Vec<Proposal>, Error> {
    sqlx::query(
        "SELECT DISTINCT ON (id) *
         FROM deadline_proposal
         WHERE project_id=$1
         ORDER BY id,revision DESC",
    )
    .bind(project)
    .fetch_all(pg.pool())
    .await?
    .iter()
    .map(decode)
    .collect()
}
/// Pending latest revisions in the participating Projects supplied by the caller.
pub async fn pending_for_projects(
    pg: &PostgresDb,
    projects: &[Uuid],
) -> Result<Vec<Proposal>, Error> {
    sqlx::query(
        "SELECT * FROM (
             SELECT DISTINCT ON (project_id, id) * FROM deadline_proposal
             WHERE project_id=ANY($1) ORDER BY project_id, id, revision DESC
         ) latest WHERE status='pending' ORDER BY project_id, id",
    )
    .bind(projects)
    .fetch_all(pg.pool())
    .await?
    .iter()
    .map(decode)
    .collect()
}

/// Court zones from the last published review of already-authorized Deadlines.
pub async fn published_timezones(
    pg: &PostgresDb,
    deadlines: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, chrono_tz::Tz>, Error> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (deadline_id) deadline_id, draft->>'timezone'
         FROM deadline_proposal
         WHERE deadline_id=ANY($1) AND status='published' AND draft->>'timezone' IS NOT NULL
         ORDER BY deadline_id, reviewed_at DESC, revision DESC, id",
    )
    .bind(deadlines)
    .fetch_all(pg.pool())
    .await?;
    rows.into_iter()
        .map(|(id, name)| {
            let zone = name
                .parse()
                .map_err(|_| Error::Invalid("invalid published court time zone"))?;
            Ok((id, zone))
        })
        .collect()
}

struct Originals {
    citations: Vec<String>,
    assets: Vec<Uuid>,
}

/// The filed Communication gives a raw email its Project scope, including bare Assets.
pub async fn clerk_message_asset(
    conn: &mut PgConnection,
    project: Uuid,
    source: &model::deadline_proposals::Evidence,
) -> Result<Uuid, Error> {
    sqlx::query_scalar(
        "SELECT s.id FROM asset s JOIN communication c ON c.asset_id=s.id
         WHERE c.project_id=$1 AND s.id=$2 AND s.sha256_hex=$3
           AND c.channel='email_inbound' AND c.direction='inbound' AND c.retired_at IS NULL
           AND (s.project_id IS NULL OR s.project_id=$1) AND s.content_type='message/rfc822'
           AND s.byte_size>0 AND s.deleted_at IS NULL AND s.purged_at IS NULL
           AND NOT EXISTS (
             SELECT FROM asset newer WHERE newer.project_id=$1 AND newer.slug=s.slug
               AND newer.deleted_at IS NULL AND newer.id>s.id
           )
         LIMIT 1 FOR SHARE OF s,c",
    )
    .bind(project)
    .bind(source.id)
    .bind(&source.sha256_hex)
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)
}

// Lock the exact originals while a revision is staged, confirmed, or published.
async fn sources(
    conn: &mut PgConnection,
    project: Uuid,
    draft: &Draft,
) -> Result<Originals, Error> {
    draft.validate().map_err(Error::Invalid)?;
    let mut citations = Vec::new();
    let mut assets = Vec::new();
    for source in &draft.evidence {
        if source.role == Role::ClerkConfirmation {
            assets.push(clerk_message_asset(conn, project, source).await?);
        } else if source.role == Role::Authority {
            let (citation, class, asset) = sqlx::query_as::<_, (String, String, Uuid)>(
                "SELECT a.citation, a.class, s.id
                 FROM authority a JOIN asset s ON s.id = a.archived_asset_id
                 WHERE a.id = $1 AND s.sha256_hex = $2 AND s.project_id IS NULL
                   AND s.content_type IN ('application/pdf','image/png','image/jpeg','application/octet-stream')
                   AND s.deleted_at IS NULL AND s.purged_at IS NULL AND s.byte_size > 0
                   AND s.source IS DISTINCT FROM 'generated' AND s.derived_from IS NULL
                   AND s.kind IS DISTINCT FROM 'transcript'
                 FOR SHARE OF a, s",
            )
            .bind(source.id)
            .bind(&source.sha256_hex)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or(Error::Invalid("filed Authority archive version is unavailable"))?;
            if citation.trim().is_empty()
                || draft
                    .calculation
                    .as_ref()
                    .is_some_and(|rule| rule.authority_class() != Some(class.as_str()))
            {
                return Err(Error::Invalid(
                    "filed Authority does not support the stated authority kind",
                ));
            }
            if !citations.contains(&citation) {
                citations.push(citation);
            }
            assets.push(asset);
        } else {
            let document = sqlx::query_scalar::<_, Uuid>(
                "SELECT s.id FROM asset s
                 WHERE s.project_id = $1 AND s.id = $2 AND s.sha256_hex = $3
                   AND s.content_type IN ('application/pdf','image/png','image/jpeg','application/octet-stream')
                   AND s.byte_size > 0 AND s.deleted_at IS NULL AND s.purged_at IS NULL
                   AND s.source IS DISTINCT FROM 'generated' AND s.derived_from IS NULL
                   AND s.kind IS DISTINCT FROM 'transcript'
                   AND NOT EXISTS (
                     SELECT FROM asset newer WHERE newer.project_id = $1 AND newer.slug = s.slug
                       AND newer.deleted_at IS NULL AND newer.id > s.id)
                   AND (NOT $4 OR (s.kind = 'order' AND NOT EXISTS (
                     SELECT FROM efiling_transactions e WHERE e.project_id = $1 AND e.needs_entered_order
                       AND s.id IN (e.submitted_document_id,e.conformed_document_id))))
                   AND (NOT $5 OR s.kind IN ('notice','filing'))
                 FOR SHARE OF s",
            )
            .bind(project)
            .bind(source.id)
            .bind(&source.sha256_hex)
            .bind(source.role == Role::SignedOrder)
            .bind(source.role == Role::HearingNotice)
            .fetch_optional(&mut *conn)
            .await?;
            if document.is_none() {
                return Err(Error::Invalid(
                    "evidence source version is unavailable in this Project",
                ));
            }
            assets.push(source.id);
        }
    }
    Ok(Originals { citations, assets })
}

async fn insert(
    conn: &mut PgConnection,
    project: Uuid,
    id: Uuid,
    rev: i64,
    target: Option<Uuid>,
    draft: &Draft,
    verified: &[VerifiedForgejo],
) -> Result<Proposal, Error> {
    let originals = sources(conn, project, draft).await?;
    let receipts = receipts::capture(conn, project, draft, &originals.assets, verified).await?;
    let row = sqlx::query(
        "INSERT INTO deadline_proposal(project_id,id,revision,deadline_id,draft,target_deadline_id,source_receipts)
         VALUES($1,$2,$3,$4,$5,CASE WHEN $3=1 THEN $4 ELSE NULL END,$6)
         RETURNING *",
    )
    .bind(project)
    .bind(id)
    .bind(rev)
    .bind(target)
    .bind(serde_json::to_value(draft)?)
    .bind(sqlx::types::Json(receipts))
    .fetch_one(conn)
    .await?;
    decode(&row)
}
pub async fn stage(
    pg: &PostgresDb,
    project: Uuid,
    id: Uuid,
    target: Option<Uuid>,
    draft: &Draft,
) -> Result<Proposal, Error> {
    stage_verified(pg, project, id, target, draft, &[]).await
}
pub async fn stage_verified(
    pg: &PostgresDb,
    project: Uuid,
    id: Uuid,
    target: Option<Uuid>,
    draft: &Draft,
    verified: &[VerifiedForgejo],
) -> Result<Proposal, Error> {
    let mut tx = pg.pool().begin().await?;
    lock(&mut tx, project).await?;
    if let Some(current) = latest(&mut tx, project, id).await? {
        let first = sqlx::query(
            "SELECT * FROM deadline_proposal WHERE project_id=$1 AND id=$2 AND revision=1",
        )
        .bind(project)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        let original_target: Option<Uuid> = first.try_get("target_deadline_id")?;
        let first = decode(&first)?;
        if first.draft != *draft || original_target != target {
            return Err(Error::Conflict);
        }
        return Ok(current);
    }
    if let Some(target) = target {
        if sqlx::query_scalar::<_, Uuid>(
            "SELECT id
         FROM project_deadlines
         WHERE project_id=$1
         AND id=$2
         AND status='open'
         FOR UPDATE",
        )
        .bind(project)
        .bind(target)
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
        {
            return Err(Error::Invalid(
                "target must be an open Deadline in this Project",
            ));
        }
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM deadline_proposal WHERE deadline_id=$1)",
        )
        .bind(target)
        .fetch_one(&mut *tx)
        .await?
        {
            return Err(Error::Conflict);
        }
    }
    preflight_hearing(&mut tx, project, target, draft, None).await?;
    let result = insert(&mut tx, project, id, 1, target, draft, verified).await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn correct(
    pg: &PostgresDb,
    project: Uuid,
    id: Uuid,
    revision: i64,
    draft: &Draft,
) -> Result<Proposal, Error> {
    correct_verified(pg, project, id, revision, draft, &[]).await
}
pub async fn correct_verified(
    pg: &PostgresDb,
    project: Uuid,
    id: Uuid,
    revision: i64,
    draft: &Draft,
    verified: &[VerifiedForgejo],
) -> Result<Proposal, Error> {
    let mut tx = pg.pool().begin().await?;
    lock(&mut tx, project).await?;
    let current = latest(&mut tx, project, id).await?.ok_or(Error::NotFound)?;
    if current.revision != revision || current.status == Status::Approved {
        return Err(Error::Conflict);
    }
    sqlx::query(
        "UPDATE deadline_proposal
         SET next_attempt_at=now()
         WHERE project_id=$1
         AND id=$2
         AND revision=$3",
    )
    .bind(project)
    .bind(id)
    .bind(revision)
    .execute(&mut *tx)
    .await?;
    let result = insert(
        &mut tx,
        project,
        id,
        revision.checked_add(1).ok_or(Error::Conflict)?,
        current.deadline_id,
        draft,
        verified,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn decide(
    pg: &PostgresDb,
    project: Uuid,
    id: Uuid,
    actor: Uuid,
    revision: i64,
    decision: Decision,
) -> Result<Proposal, Error> {
    let mut tx = pg.pool().begin().await?;
    lock(&mut tx, project).await?;
    let authorized = sqlx::query_scalar::<_, Uuid>(
        "SELECT p.id
         FROM person p
         JOIN person_project_role r ON r.person_id=p.id
         WHERE r.project_id=$1
         AND p.id=$2
         AND p.role IN ('lawyer','admin','owner')
         AND NOT r.is_client_dri
         AND NOT (r.participation=ANY($3))
         FOR SHARE OF p,r",
    )
    .bind(project)
    .bind(actor)
    .bind(crate::projects::PARTICIPATION_CLIENT_SIDE)
    .fetch_optional(&mut *tx)
    .await?;
    if authorized.is_none() {
        return Err(Error::Forbidden);
    }
    let current = latest(&mut tx, project, id).await?.ok_or(Error::NotFound)?;
    if current.revision != revision {
        return Err(Error::Conflict);
    }
    let (state, reason) = match decision {
        Decision::Confirm if matches!(current.status, Status::Approved | Status::Published) => {
            return Ok(current)
        }
        Decision::Confirm if current.status == Status::Pending => {
            current.draft.reviewed_due().map_err(Error::Invalid)?;
            reviewed_sources(&mut tx, &current).await?;
            preflight_hearing(
                &mut tx,
                project,
                current.deadline_id,
                &current.draft,
                Some(actor),
            )
            .await?;
            ("approved", None)
        }
        Decision::Return { reason } if reason.trim().is_empty() || reason.len() > 2000 => {
            return Err(Error::Invalid(
                "a return reason is required (up to 2000 bytes)",
            ))
        }
        Decision::Return { reason }
            if current.status == Status::Returned
                && current.reason.as_deref() == Some(reason.trim()) =>
        {
            return Ok(current)
        }
        Decision::Return { reason } if current.status == Status::Pending => {
            ("returned", Some(reason.trim().to_owned()))
        }
        _ => return Err(Error::Conflict),
    };
    let row = sqlx::query(
        "UPDATE deadline_proposal
         SET status=$4,reviewer_id=$5,reviewed_at=now(),next_attempt_at=now(),reason=$6
         WHERE project_id=$1
         AND id=$2
         AND revision=$3
         RETURNING *",
    )
    .bind(project)
    .bind(id)
    .bind(revision)
    .bind(state)
    .bind(actor)
    .bind(reason)
    .fetch_one(&mut *tx)
    .await?;
    let result = decode(&row)?;
    tx.commit().await?;
    Ok(result)
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Job {
    pub project_id: Uuid,
    pub id: Uuid,
    pub revision: i64,
    pub attempt: i32,
}

#[cfg(test)]
pub(crate) async fn approved(pg: &PostgresDb) -> Result<Vec<Job>, Error> {
    let rows = sqlx::query(
        "SELECT project_id,id,revision,attempt
         FROM deadline_proposal
         WHERE status='approved'
         AND next_attempt_at<=now()
         ORDER BY next_attempt_at,id
         LIMIT 50",
    )
    .fetch_all(pg.pool())
    .await?;
    rows.iter().map(job_from_row).collect()
}
/// Only revision state, never the draft or cited material, enters a DBOS checkpoint.
pub async fn phase(pg: &PostgresDb, job: Job) -> Result<Status, Error> {
    let (revision, status): (i64, String) = sqlx::query_as(
        "SELECT revision, status FROM deadline_proposal
         WHERE project_id=$1 AND id=$2 ORDER BY revision DESC LIMIT 1",
    )
    .bind(job.project_id)
    .bind(job.id)
    .fetch_optional(pg.pool())
    .await?
    .ok_or(Error::NotFound)?;
    if revision != job.revision {
        return Ok(Status::Returned);
    }
    Ok(serde_json::from_value(status.into())?)
}

/// A stable outbox entry starts each revision, including a draft waiting on its lawyer.
/// Revisiting active entries also detects a stopped worker and repairs a lost wakeup.
pub async fn work(pg: &PostgresDb) -> Result<Vec<Job>, Error> {
    let rows = sqlx::query(
        "SELECT project_id,id,revision,attempt
         FROM deadline_proposal
         WHERE NOT worker_settled
         AND next_attempt_at<=now()
         ORDER BY next_attempt_at,id
         LIMIT 50",
    )
    .fetch_all(pg.pool())
    .await?;
    rows.iter().map(job_from_row).collect()
}
fn job_from_row(r: &sqlx::postgres::PgRow) -> Result<Job, Error> {
    Ok(Job {
        project_id: r.try_get("project_id")?,
        id: r.try_get("id")?,
        revision: r.try_get("revision")?,
        attempt: r.try_get("attempt")?,
    })
}

pub async fn observe(pg: &PostgresDb, job: Job, terminal: bool) -> Result<(), Error> {
    sqlx::query(
        "UPDATE deadline_proposal AS d
         SET worker_settled=$5
         AND (status IN ('returned','published') OR EXISTS(SELECT
         FROM deadline_proposal n
         WHERE (n.project_id,n.id)=(d.project_id,d.id)
         AND n.revision>d.revision)), attempt=attempt+CASE WHEN $5 THEN 1 ELSE 0 END, next_attempt_at=now()+CASE WHEN $5 THEN interval '1 minute'*least(60,attempt+1) ELSE interval '45 seconds' END
         WHERE project_id=$1
         AND id=$2
         AND revision=$3
         AND attempt=$4",
    )
        .bind(job.project_id)
        .bind(job.id)
        .bind(job.revision)
        .bind(job.attempt)
        .bind(terminal)
        .execute(pg.pool()).await?;
    Ok(())
}

pub async fn publish(pg: &PostgresDb, job: Job) -> Result<(), Error> {
    let mut tx = pg.pool().begin().await?;
    lock(&mut tx, job.project_id).await?;
    let row = latest(&mut tx, job.project_id, job.id)
        .await?
        .ok_or(Error::NotFound)?;
    if row.revision != job.revision || row.status != Status::Approved {
        return Ok(());
    }
    let reviewer: Option<Uuid> = sqlx::query_scalar(
        "SELECT reviewer_id FROM deadline_proposal WHERE project_id=$1 AND id=$2 AND revision=$3",
    )
    .bind(job.project_id)
    .bind(job.id)
    .bind(job.revision)
    .fetch_one(&mut *tx)
    .await?;
    // A rejected member of a series must leave every day and preparation row untouched.
    let result = match reviewed_sources(&mut tx, &row).await {
        Ok(citations) => {
            use sqlx::Acquire as _;
            let mut publication = (&mut *tx).begin().await?;
            match crate::project_deadlines::publish_reviewed(
                &mut publication,
                &row,
                &citations,
                reviewer,
            )
            .await
            {
                Ok(deadline) => {
                    follow_up_unknown_hearing(&mut publication, &deadline, reviewer).await?;
                    publication.commit().await?;
                    Ok(deadline)
                }
                Err(error) => {
                    publication.rollback().await?;
                    Err(Error::from(error))
                }
            }
        }
        Err(error) => Err(error),
    };
    let deadline = match result {
        Ok(deadline) => deadline,
        Err(
            error @ (Error::Invalid(_)
            | Error::Deadline(DeadlineError::Invalid(_) | DeadlineError::NotFound)),
        ) => {
            let reason = match error {
                Error::Deadline(DeadlineError::Invalid(message)) => message,
                _ => {
                    "The approved evidence or target Deadline changed. Review the latest revision."
                        .into()
                }
            };
            sqlx::query(
                "UPDATE deadline_proposal SET status='returned',reason=$4
                WHERE project_id=$1 AND id=$2 AND revision=$3",
            )
            .bind(job.project_id)
            .bind(job.id)
            .bind(job.revision)
            .bind(reason)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    sqlx::query(
        "UPDATE deadline_proposal
         SET status='published',deadline_id=$4
         WHERE project_id=$1
         AND id=$2
         AND revision=$3
         AND status='approved'",
    )
    .bind(job.project_id)
    .bind(job.id)
    .bind(job.revision)
    .bind(deadline.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn preflight_hearing(
    conn: &mut PgConnection,
    project: Uuid,
    target: Option<Uuid>,
    draft: &Draft,
    reviewer: Option<Uuid>,
) -> Result<(), Error> {
    use crate::postgres::project_deadlines::{check_appearance_slot, lock_project, AppearanceSlot};
    use model::project_deadlines::{is_court_hearing, Appearance, CalendarRole};

    let Some(start) = draft.due_at else {
        return Ok(());
    };
    let role = draft
        .calendar_role
        .unwrap_or(CalendarRole::Firm)
        .to_string();
    if !is_court_hearing(&role, draft.category) {
        return Ok(());
    }
    let mut starts = vec![start];
    if let Some(details) = &draft.hearing {
        details
            .validate_appearance(draft.category, start)
            .map_err(Error::Invalid)?;
        if let Some(Appearance::TrialDay {
            additional_starts,
            cancel,
            ..
        }) = &details.appearance
        {
            if *cancel {
                return Ok(());
            }
            starts.extend(additional_starts);
        }
    }
    lock_project(conn, project).await?;
    let owner = sqlx::query_scalar(
        "SELECT COALESCE((SELECT owner_person_id FROM project_deadlines WHERE project_id=$1 AND id=$2), $3,
           (SELECT person_id FROM person_project_role WHERE project_id=$1 AND is_lawyer_dri LIMIT 1))",
    ).bind(project).bind(target).bind(reviewer).fetch_one(&mut *conn).await?;
    for start in starts {
        check_appearance_slot(
            conn,
            project,
            target.unwrap_or_default(),
            owner,
            AppearanceSlot {
                start,
                court_hearing: true,
                details: draft.hearing.as_ref(),
            },
        )
        .await?;
    }
    Ok(())
}

async fn follow_up_unknown_hearing(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    deadline: &crate::project_deadlines::Deadline,
    reviewer: Option<Uuid>,
) -> Result<(), Error> {
    use model::project_deadlines::{HearingAttendance, HearingMode};

    let Some(reviewer) = reviewer else {
        return Ok(());
    };
    let attendance = deadline
        .hearing
        .as_ref()
        .and_then(|hearing| hearing.attendance.as_ref());
    if !deadline.is_court_hearing()
        || deadline.status != crate::project_deadlines::STATUS_OPEN
        || attendance.map_or(HearingMode::Unknown, HearingAttendance::mode) != HearingMode::Unknown
    {
        return Ok(());
    }
    let title = "Confirm whether remote appearance is authorized";
    let already_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(
          SELECT FROM project_task_events e JOIN project_task t ON t.id=e.project_task_id
          WHERE t.project_id=$1 AND e.event_kind='created'
            AND e.after_state->>'title'=$2 AND e.after_state->'handoff'->>'deadline_id'=$3
        )",
    )
    .bind(deadline.project_id)
    .bind(title)
    .bind(deadline.id.to_string())
    .fetch_one(&mut **tx)
    .await?;
    if already_exists {
        return Ok(());
    }
    let local_date = attendance
        .and_then(|details| details.request_cutoff)
        .or_else(|| deadline.due_at.parse().ok())
        .and_then(|at| at.date_naive().pred_opt());
    let assignee = sqlx::query_scalar(
        "SELECT person_id FROM person_project_role WHERE project_id=$1
         AND (person_id=$2 OR is_lawyer_dri) AND NOT (participation = ANY($3))
         ORDER BY (person_id=$2) DESC, person_id LIMIT 1",
    )
    .bind(deadline.project_id)
    .bind(reviewer)
    .bind(crate::projects::PARTICIPATION_CLIENT_SIDE)
    .fetch_optional(&mut **tx)
    .await?;
    crate::tasks::create_task_on(
        tx, deadline.project_id, reviewer,
        &crate::tasks::NewProjectTask {
            title: title.into(),
            body: Some("Verify the court’s current instructions and record the confirmed appearance mode for lawyer review.".into()),
            assignee_id: assignee,
            due_on: local_date,
            filing: None,
        },
        Some(&crate::task_handoffs::Handoff {
            responsible_role: "lawyer".into(),
            retry_on_release: None,
            communication_id: None,
            deadline_id: Some(deadline.id),
            issue: None,
        }),
    ).await.map_err(|error| match error {
        crate::tasks::ProjectTaskError::Database(error) => Error::from(error),
        _ => Error::Invalid("the reviewed hearing follow-up Task could not be assigned"),
    })?;
    Ok(())
}

async fn reviewed_sources(conn: &mut PgConnection, row: &Proposal) -> Result<Vec<String>, Error> {
    let originals = sources(conn, row.project_id, &row.draft).await?;
    receipts::check(
        conn,
        row.project_id,
        row.id,
        row.revision,
        &row.draft,
        &originals.assets,
    )
    .await?;
    Ok(originals.citations)
}

#[cfg(test)]
mod hearing_tests {
    use super::*;

    #[tokio::test]
    async fn reviewed_unknown_attendance_records_one_task_before_the_request_cutoff() {
        crate::test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let project = crate::test_support::seed_project_on_firm(&db, None, "Synthetic hearing follow-up").await;
            let pg = PostgresDb::application().await.unwrap();
            let reviewer = Uuid::now_v7();
            sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Reviewer',$2,'lawyer')")
                .bind(reviewer).bind(format!("{reviewer}@example.test")).execute(pg.pool()).await.unwrap();
            sqlx::query("INSERT INTO person_project_role (person_id,project_id,participation) VALUES ($1,$2,'lawyer')")
                .bind(reviewer).bind(project.id).execute(pg.pool()).await.unwrap();
            let hearing = crate::project_deadlines::create(&db, &crate::project_deadlines::NewDeadline {
                project_id: project.id,
                title: Some("Synthetic hearing".into()),
                description: None,
                due_at: "2026-12-15T20:00:00Z".into(),
                due_on: None,
                hearing: Some(model::project_deadlines::Hearing {
                    attendance: Some(model::project_deadlines::HearingAttendance {
                        request_cutoff: Some("2026-12-13T16:00:00-08:00".parse().unwrap()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                effort_minutes: None,
                authority_kind: "court_order".into(),
                authority: "Synthetic signed source".into(),
                source: "lawyer".into(),
                source_document_id: None,
                owner_person_id: Some(reviewer),
                calendar_role: "hearing".into(),
                category: Some("hearing".into()),
                internal_lead_days: None,
                client_lead_days: None,
                replay_key: None,
                filing: None,
            }).await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            for _ in 0..2 {
                follow_up_unknown_hearing(&mut tx, &hearing, Some(reviewer)).await.unwrap();
            }
            tx.commit().await.unwrap();
            let tasks = crate::tasks::list_for_project(&pg, project.id).await.unwrap();
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].due_on.unwrap().to_string(), "2026-12-12");
            assert_eq!(tasks[0].assignee_id, Some(reviewer));
        }).await;
    }
}

#[cfg(test)]
mod citation_tests {
    use super::*;
    use model::deadline_proposals::{Evidence, ForgejoPin, ForgejoRepository};

    fn evidence(role: Role, id: Uuid, digest: &str) -> Evidence {
        Evidence {
            role,
            id,
            sha256_hex: digest.into(),
            page: 1,
            rects: Vec::new(),
            excerpt: None,
            forgejo: None,
        }
    }

    /// Replace what a revision saved, as a row written by another release holds it.
    async fn rewrite(pg: &PostgresDb, id: Uuid, receipts: serde_json::Value) {
        let mut tx = pg.pool().begin().await.unwrap();
        sqlx::raw_sql("SET LOCAL session_replication_role=replica")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE deadline_proposal SET source_receipts=NULLIF($2,'null'::jsonb) WHERE id=$1",
        )
        .bind(id)
        .bind(receipts)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// A citation opens only the original its own revision verified, and the
    /// name of an Authority shows only to someone who may read Authorities.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One proposal carries every state of its citations.
    async fn a_citation_opens_only_its_verified_original_and_names_an_authority_to_its_readers() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let pg = PostgresDb::application().await.unwrap();
            let (firm, _) =
                crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
            let project =
                crate::test_support::seed_project_on_firm(&db, Some(firm), "Sample matter").await;
            let digest = "a".repeat(64);
            let [document, archive, authority, message, id] =
                std::array::from_fn(|_| Uuid::now_v7());
            for (asset, on, content_type) in [
                (document, Some(project.id), "application/pdf"),
                (archive, None, "application/pdf"),
                (message, Some(project.id), "message/rfc822"),
            ] {
                sqlx::query(
                    "INSERT INTO asset (id,storage_key,filename,content_type,byte_size,sha256_hex,project_id,visibility)
                     VALUES ($1,$2,'order.pdf',$4,100,$3,$5,'internal')",
                )
                .bind(asset)
                .bind(format!("synthetic/{asset}"))
                .bind(&digest)
                .bind(content_type)
                .bind(on)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            sqlx::query(
                "INSERT INTO authority (id,class,citation,title,archived_asset_id)
                 VALUES ($1,'rule','Sample Rule 6','Sample Rule',$2)",
            )
            .bind(authority)
            .bind(archive)
            .execute(pg.pool())
            .await
            .unwrap();
            let mut draft: Draft = serde_json::from_value(serde_json::json!({
                "kind": "signed_order", "title": "Sample deadline", "timezone": "America/Los_Angeles",
                "due_on": "2026-12-30", "due_at": null, "cutoff": null, "category": null,
                "calendar_role": null, "hearing": null, "calculation": null
            }))
            .unwrap();
            draft.evidence = vec![
                evidence(Role::Trigger, document, &digest),
                evidence(Role::Authority, authority, &digest),
            ];
            let proposal = stage(&pg, project.id, id, None, &draft).await.unwrap();
            let proposals = [proposal];
            let named = (true, authority, digest.clone());
            let lawyer = source_labels(&pg, project.id, &proposals, true).await.unwrap();
            assert_eq!(lawyer.get(&named).map(String::as_str), Some("Sample Rule 6"));
            let clerk = source_labels(&pg, project.id, &proposals, false).await.unwrap();
            assert!(!clerk.contains_key(&named));
            assert_eq!(clerk.len(), 1);

            let receipt = async |index| evidence_receipt(&pg, project.id, id, 1, index).await.unwrap();
            assert_eq!(receipt(0).await.unwrap().asset_id, document);
            assert_eq!(receipt(1).await.unwrap().asset_id, archive);
            assert!(receipt(2).await.is_none());
            assert!(receipt(usize::MAX).await.is_none());

            let assets = [document, archive];
            let check = async |draft: &Draft| {
                let mut conn = pg.pool().acquire().await.unwrap();
                receipts::check(&mut conn, project.id, id, 1, draft, &assets).await
            };
            check(&draft).await.unwrap();
            let mut pinned = draft.clone();
            pinned.evidence[0].forgejo = Some(ForgejoPin {
                repository: ForgejoRepository::Project,
                commit: "c".repeat(40),
                path: "orders/order.pdf".into(),
            });
            assert!(matches!(check(&pinned).await, Err(Error::Invalid(_))));
            let (owner, name): (String, String) = sqlx::query_as(
                "SELECT f.slug,p.code FROM project p JOIN firm f ON f.id=p.firm_id WHERE p.id=$1",
            )
            .bind(project.id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let verified = VerifiedForgejo {
                project_id: project.id,
                firm_id: firm,
                source_id: document,
                asset_id: document,
                sha256_hex: digest.clone(),
                pin: pinned.evidence[0].forgejo.clone().unwrap(),
                origin: "https://git.example.test".into(),
                owner,
                name,
                repository_id: 7,
            };
            let mut conn = pg.pool().acquire().await.unwrap();
            let captured =
                receipts::capture(&mut conn, project.id, &pinned, &assets, &[verified]).await;
            drop(conn);
            let mut saved = captured.unwrap();
            assert_eq!(saved[0].forgejo.as_ref().unwrap().repository_id, 7);
            rewrite(&pg, id, serde_json::to_value(&saved).unwrap()).await;
            check(&pinned).await.unwrap();
            saved[0].forgejo.as_mut().unwrap().firm_id = Uuid::now_v7();
            rewrite(&pg, id, serde_json::to_value(&saved).unwrap()).await;
            assert!(matches!(check(&pinned).await, Err(Error::Invalid(_))));
            // A revision that predates receipts opens its own document, and
            // proves nothing about a Forgejo commit.
            rewrite(&pg, id, serde_json::Value::Null).await;
            check(&draft).await.unwrap();
            assert!(matches!(
                check(&pinned).await,
                Err(Error::Invalid("the Forgejo citation has no verification receipt"))
            ));
            assert_eq!(receipt(0).await.unwrap().asset_id, document);

            let hearing: Draft = serde_json::from_value(serde_json::json!({
                "kind": "court_setting", "title": "Sample hearing", "timezone": "America/Los_Angeles",
                "due_on": null, "due_at": "2026-12-30T10:00:00-08:00", "cutoff": null,
                "category": "hearing", "calendar_role": "hearing", "hearing": {}, "calculation": null,
                "evidence": [Evidence {
                    excerpt: Some("Sample".into()),
                    ..evidence(Role::ClerkConfirmation, message, &digest)
                }]
            }))
            .unwrap();
            let [spine, confirmed] = std::array::from_fn(|_| Uuid::now_v7());
            sqlx::query(
                "INSERT INTO communication (id,project_id,channel,direction,body,occurred_at,asset_id,inserted_at,updated_at)
                 VALUES ($1,$2,'email_inbound','inbound','Sample',now(),$3,now(),now())",
            )
            .bind(spine)
            .bind(project.id)
            .bind(message)
            .execute(pg.pool())
            .await
            .unwrap();
            stage(&pg, project.id, confirmed, None, &hearing).await.unwrap();
            let opened = async || evidence_receipt(&pg, project.id, confirmed, 1, 0).await.unwrap();
            assert_eq!(opened().await.unwrap().asset_id, message);
            rewrite(&pg, confirmed, serde_json::json!([{ "asset_id": document }])).await;
            assert!(opened().await.is_none());
            rewrite(&pg, confirmed, serde_json::json!([{ "asset_id": message }])).await;
            sqlx::query(
                "UPDATE communication SET retired_at=now(), retirement_reason='Sample refiling',
                 retired_by=(SELECT id FROM person LIMIT 1) WHERE id=$1",
            )
                .bind(spine)
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(opened().await.is_none());
            crate::test_support::hide_table(&pg, "communication").await;
            assert!(evidence_receipt(&pg, project.id, confirmed, 1, 0).await.is_err());
            crate::test_support::restore_table(&pg, "communication").await;
        })
        .await;
    }
}
