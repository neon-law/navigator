//! Review, convert, or retire legacy internal Deadlines without losing their evidence.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::postgres::matter::{authority_for, MatterAuthorityError};
use crate::postgres::project_deadlines::{lock_project, next_sequence};
use crate::project_deadlines::{self, Deadline, DeadlineError, STATUS_OPEN};
use crate::task_handoffs::Handoff;
use crate::tasks::{self, NewProjectTask, ProjectTaskError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Convert,
    RetireCompleted,
    RetireSuperseded,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReviewedDisposition {
    pub action: Action,
    pub reviewed_updated_at: DateTime<Utc>,
    pub existing_task_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Receipt {
    pub deadline_id: Uuid,
    pub decision: ReviewedDisposition,
    pub actor_person_id: Uuid,
    pub applied_at: DateTime<Utc>,
    pub task_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct Candidate {
    pub deadline: Deadline,
    pub civil_due_on: NaiveDate,
    pub matching_task_ids: Vec<Uuid>,
    pub eligible_for_disposition: bool,
    pub one_minute_marker: bool,
    pub project_href: String,
}

#[derive(Debug, Serialize)]
pub struct Preview {
    pub recorded_calendar_id: Option<String>,
    pub calendar_href: Option<String>,
    pub candidates: Vec<Candidate>,
}

fn eligible(deadline: &Deadline) -> bool {
    deadline.status == STATUS_OPEN
        && deadline.authority_kind == "internal"
        && deadline.calendar_role == "firm"
        && matches!(
            deadline.category.as_deref(),
            None | Some("internal" | "tickler")
        )
        && deadline.hearing.is_none()
        && deadline.source_document_id.is_none()
        && deadline.client_lead_days.is_none()
        && !deadline.calendar_review_pending
}

fn civil_date(deadline: &Deadline, zone: chrono_tz::Tz) -> Result<NaiveDate, DeadlineError> {
    if let Some(due) = &deadline.due_on {
        return Ok(due.date);
    }
    DateTime::parse_from_rfc3339(&deadline.due_at)
        .map(|instant| instant.with_timezone(&zone).date_naive())
        .map_err(|_| DeadlineError::Invalid("Deadline has an unreadable due instant".into()))
}

async fn matches(
    conn: &mut sqlx::PgConnection,
    deadline: &Deadline,
    due_on: NaiveDate,
    for_update: bool,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let query =
        "SELECT id FROM project_task WHERE project_id=$1 AND state<>'done' AND deleted_at IS NULL
        AND (handoff->>'deadline_id' = $2 OR
        (handoff->>'deadline_id' IS NULL AND title = $3
         AND due_on = $4 AND assignee_id IS NOT DISTINCT FROM $5))
        ORDER BY id";
    let lock = if for_update { " FOR UPDATE" } else { "" };
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("{query}{lock}")))
        .bind(deadline.project_id)
        .bind(deadline.id.to_string())
        .bind(deadline.title.as_deref().map(str::trim))
        .bind(due_on)
        .bind(deadline.owner_person_id)
        .fetch_all(conn)
        .await
}

/// Show open Candidates and matching Tasks without writing to Navigator or Google.
pub async fn preview(
    db: &ApplicationStore,
    project_id: Uuid,
    only_one_minute: bool,
) -> Result<Preview, DeadlineError> {
    let project = crate::projects::find_by_id(db, project_id)
        .await?
        .ok_or(DeadlineError::NotFound)?;
    let zone = crate::projects::calendar_timezone(db, &project).await?;
    let pg = authority_for("project_deadlines").await?;
    let deadlines = project_deadlines::list(db, project.id).await?;
    let mut conn = pg
        .pool()
        .acquire()
        .await
        .map_err(MatterAuthorityError::from)?;
    let mut candidates = Vec::new();
    for deadline in deadlines
        .into_iter()
        .filter(|row| row.status == STATUS_OPEN)
    {
        let one_minute_marker = matches!(
            crate::deadline_calendar::deadline_event(&deadline, &project.code, None, zone)
                .map(|event| event.timing),
            Ok(cloud::calendar::EventTiming::Due)
        );
        if only_one_minute && !one_minute_marker {
            continue;
        }
        let civil_due_on = civil_date(&deadline, zone)?;
        let eligible_for_disposition = eligible(&deadline);
        let matching_task_ids = if eligible_for_disposition {
            matches(&mut conn, &deadline, civil_due_on, false)
                .await
                .map_err(MatterAuthorityError::from)?
        } else {
            Vec::new()
        };
        candidates.push(Candidate {
            project_href: format!("/app/projects/{}", project.code),
            deadline,
            civil_due_on,
            matching_task_ids,
            eligible_for_disposition,
            one_minute_marker,
        });
    }
    let calendar_href = project.calendar_id.as_deref().and_then(|id| {
        let mut link = url::Url::parse("https://calendar.google.com/calendar/r").ok()?;
        link.query_pairs_mut().append_pair("cid", id);
        Some(link.into())
    });
    Ok(Preview {
        calendar_href,
        recorded_calendar_id: project.calendar_id,
        candidates,
    })
}

fn task_error(error: ProjectTaskError) -> DeadlineError {
    match error {
        ProjectTaskError::Invalid(_) | ProjectTaskError::AssigneeNotParticipant => {
            DeadlineError::Invalid(error.to_string())
        }
        ProjectTaskError::Database(error) => MatterAuthorityError::from(error).into(),
        _ => DeadlineError::WriteReturnedNothing,
    }
}

async fn convert(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    deadline: &Deadline,
    due_on: NaiveDate,
    actor_id: Uuid,
    selected: Option<Uuid>,
) -> Result<Uuid, DeadlineError> {
    let matching = matches(tx, deadline, due_on, true)
        .await
        .map_err(MatterAuthorityError::from)?;
    let reuse = match (selected, matching.as_slice()) {
        (Some(id), rows) if rows.contains(&id) => Some(id),
        (Some(_), _) => {
            return Err(DeadlineError::Invalid(
                "selected Task no longer matches".into(),
            ))
        }
        (None, []) => None,
        (None, [id]) => Some(*id),
        (None, _) => {
            return Err(DeadlineError::Invalid(
                "review the matching Tasks and select one explicitly".into(),
            ))
        }
    };

    let handoff = Handoff {
        responsible_role: "lawyer".into(),
        retry_on_release: None,
        communication_id: None,
        deadline_id: Some(deadline.id),
        issue: None,
    };
    if let Some(id) = reuse {
        tasks::set_audit_context(tx, actor_id, "details_changed")
            .await
            .map_err(MatterAuthorityError::from)?;
        sqlx::query(
            "UPDATE project_task SET handoff =
              CASE WHEN handoff IS NULL THEN $2
                   ELSE jsonb_set(handoff, '{deadline_id}', $2->'deadline_id') END,
              updated_at=now()
             WHERE id=$1 AND handoff->>'deadline_id' IS NULL",
        )
        .bind(id)
        .bind(Json(&handoff))
        .execute(&mut **tx)
        .await
        .map_err(MatterAuthorityError::from)?;
        return Ok(tasks::fetch_for_update(tx, id)
            .await
            .map_err(task_error)?
            .id);
    }
    let task = tasks::create_task_on(
        tx,
        deadline.project_id,
        actor_id,
        &NewProjectTask {
            title: deadline.title.clone().ok_or_else(|| {
                DeadlineError::Invalid(
                    "give the Deadline a clear action title before conversion".into(),
                )
            })?,
            body: deadline
                .description
                .clone()
                .filter(|body| !body.trim().is_empty()),
            assignee_id: deadline.owner_person_id,
            due_on: Some(due_on),
            filing: None,
        },
        Some(&handoff),
    )
    .await
    .map_err(task_error)?;
    Ok(task.id)
}

/// Read back the Task and cancel the reviewed internal Deadline in one transaction.
/// Exact retries return the original receipt, even if the response was lost.
pub async fn apply(
    db: &ApplicationStore,
    project_id: Uuid,
    deadline_id: Uuid,
    actor_person_id: Uuid,
    decision: ReviewedDisposition,
) -> Result<Receipt, DeadlineError> {
    let project = crate::projects::find_by_id(db, project_id)
        .await?
        .ok_or(DeadlineError::NotFound)?;
    let zone = crate::projects::calendar_timezone(db, &project).await?;
    let pg = authority_for("project_deadlines").await?;
    let mut tx = pg
        .pool()
        .begin()
        .await
        .map_err(MatterAuthorityError::from)?;
    lock_project(&mut tx, project_id).await?;
    let (Json(deadline), receipt): (Json<Deadline>, Option<Json<Receipt>>) = sqlx::query_as(
        "SELECT to_jsonb(d), d.task_disposition FROM project_deadlines d
         WHERE project_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(project_id)
    .bind(deadline_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(MatterAuthorityError::from)?
    .ok_or(DeadlineError::NotFound)?;

    if let Some(Json(receipt)) = receipt {
        return if receipt.decision == decision {
            Ok(receipt)
        } else {
            Err(DeadlineError::Conflict)
        };
    }
    if deadline.updated_at.parse::<DateTime<Utc>>().ok() != Some(decision.reviewed_updated_at) {
        return Err(DeadlineError::Conflict);
    }
    if !eligible(&deadline) {
        return Err(DeadlineError::Invalid(
            "only an open internal Deadline with no external, appearance, or client evidence can be disposed".into(),
        ));
    }
    let task_id = if decision.action == Action::Convert {
        Some(
            convert(
                &mut tx,
                &deadline,
                civil_date(&deadline, zone)?,
                actor_person_id,
                decision.existing_task_id,
            )
            .await?,
        )
    } else {
        if decision.existing_task_id.is_some() {
            return Err(DeadlineError::Invalid(
                "retirement does not select a Task".into(),
            ));
        }
        None
    };
    let receipt = Receipt {
        deadline_id,
        decision,
        actor_person_id,
        applied_at: Utc::now(),
        task_id,
    };
    sqlx::query(
        "UPDATE project_deadlines SET status='cancelled', task_disposition=$2,
         updated_at=$3, calendar_sequence=$4 WHERE id=$1 AND project_id=$5",
    )
    .bind(deadline_id)
    .bind(Json(&receipt))
    .bind(receipt.applied_at)
    .bind(next_sequence(&deadline)?)
    .bind(project_id)
    .execute(&mut *tx)
    .await
    .map_err(MatterAuthorityError::from)?;
    tx.commit().await.map_err(MatterAuthorityError::from)?;
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postgres::PostgresDb;
    use crate::test_support;
    use serde_json::json;

    async fn lawyer(pg: &PostgresDb, project: Option<Uuid>) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Lawyer',$2,'lawyer')",
        )
        .bind(id)
        .bind(format!("{id}@example.com"))
        .execute(pg.pool())
        .await
        .unwrap();
        if let Some(project) = project {
            sqlx::query(
                "INSERT INTO person_project_role (person_id,project_id,participation)
                        VALUES ($1,$2,'lawyer')",
            )
            .bind(id)
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        }
        id
    }

    async fn seed(
        pg: &PostgresDb,
        project: Uuid,
        title: &str,
        owner: Uuid,
        kind: &str,
        category: &str,
    ) -> Uuid {
        let id = Uuid::now_v7();
        let hearing = (category == "hearing").then(|| json!({"duration_minutes": 45}));
        sqlx::query(
            "INSERT INTO project_deadlines
             (id, project_id, title, description, owner_person_id, due_at, authority_kind,
              authority, source, status, calendar_role, category, hearing, inserted_at, updated_at)
             VALUES ($1,$2,$3,'Confirm the synthetic result.',$4,'2026-12-12T04:00:00Z',$5,'reviewed source',
              'synthetic review','open','firm',$6,$7,'2026-12-01T12:00:00Z','2026-12-01T12:00:00Z')",
        )
        .bind(id).bind(project).bind(title).bind(owner).bind(kind).bind(category).bind(hearing)
        .execute(pg.pool()).await.unwrap();
        id
    }

    #[test]
    fn task_failures_keep_their_kind_as_deadline_errors() {
        assert!(matches!(
            task_error(ProjectTaskError::Database(sqlx::Error::RowNotFound)),
            DeadlineError::Postgres(_)
        ));
        assert!(matches!(
            task_error(ProjectTaskError::NotFound),
            DeadlineError::WriteReturnedNothing
        ));
        assert!(matches!(
            task_error(ProjectTaskError::AssigneeNotParticipant),
            DeadlineError::Invalid(message) if message.contains("participant")
        ));
    }

    #[tokio::test]
    async fn an_all_day_deadline_keeps_its_date_and_an_untitled_or_unreadable_one_is_refused() {
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let project = test_support::seed_project_on_firm(&db, None, "Synthetic dates")
                .await
                .id;
            let pg = PostgresDb::application().await.unwrap();
            let actor = lawyer(&pg, Some(project)).await;
            seed(&pg, project, "Call back", actor, "internal", "internal").await;
            let mut deadline = preview(&db, project, false)
                .await
                .unwrap()
                .candidates
                .remove(0)
                .deadline;
            assert!(eligible(&deadline));
            let category = deadline.category.replace("filing".into());
            assert!(
                !eligible(&deadline),
                "a filing date is never an internal task"
            );
            deadline.category = category;
            let zone = chrono_tz::America::Los_Angeles;
            // The stored instant is still the evening before in Nevada.
            let date = |day: &str| day.parse::<NaiveDate>().unwrap();
            assert_eq!(civil_date(&deadline, zone).unwrap(), date("2026-12-11"));
            let all_day = json!({"date": "2026-12-12", "timezone": "America/Los_Angeles"});
            deadline.due_on = Some(serde_json::from_value(all_day).unwrap());
            assert_eq!(civil_date(&deadline, zone).unwrap(), date("2026-12-12"));
            deadline.due_on = None;
            deadline.due_at = "tomorrow".into();
            assert!(matches!(
                civil_date(&deadline, zone),
                Err(DeadlineError::Invalid(_))
            ));

            deadline.title = None;
            let mut tx = pg.pool().begin().await.unwrap();
            let converted = convert(&mut tx, &deadline, date("2026-12-12"), actor, None).await;
            assert!(matches!(
                converted,
                Err(DeadlineError::Invalid(message)) if message.contains("action title")
            ));
        })
        .await;
    }

    fn decision(action: Action) -> ReviewedDisposition {
        ReviewedDisposition {
            action,
            reviewed_updated_at: "2026-12-01T12:00:00Z".parse().unwrap(),
            existing_task_id: None,
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn disposition_creates_and_reuses_tasks_preserves_external_dates_and_rolls_back_failures()
    {
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let project = test_support::seed_project_on_firm(&db, None, "Synthetic migration")
                .await
                .id;
            let pg = PostgresDb::application().await.unwrap();
            let actor = lawyer(&pg, Some(project)).await;
            let outsider = lawyer(&pg, None).await;
            let internal = seed(
                &pg,
                project,
                "Verify a delivery",
                actor,
                "internal",
                "internal",
            )
            .await;
            let matched = seed(
                &pg,
                project,
                "Prepare a review",
                actor,
                "internal",
                "tickler",
            )
            .await;
            let finished = seed(
                &pg,
                project,
                "Check a completed draft",
                actor,
                "internal",
                "internal",
            )
            .await;
            let external = seed(&pg, project, "Filing due", actor, "court_order", "court").await;
            let hearing = seed(
                &pg,
                project,
                "Timed hearing",
                actor,
                "court_order",
                "hearing",
            )
            .await;
            let invalid = seed(
                &pg,
                project,
                "Verify with nonparticipant",
                outsider,
                "internal",
                "internal",
            )
            .await;

            let ready = preview(&db, project, false).await.unwrap();
            assert!(ready
                .candidates
                .iter()
                .any(|row| row.deadline.id == external && !row.eligible_for_disposition));
            assert!(ready
                .candidates
                .iter()
                .any(|row| row.deadline.id == hearing && !row.eligible_for_disposition));
            let civil = ready
                .candidates
                .iter()
                .find(|row| row.deadline.id == matched)
                .unwrap()
                .civil_due_on;
            assert_eq!(civil.to_string(), "2026-12-11");
            let task = tasks::create(
                &pg,
                project,
                actor,
                &NewProjectTask {
                    title: "Prepare a review".into(),
                    body: None,
                    assignee_id: Some(actor),
                    due_on: Some(civil),
                    filing: None,
                },
            )
            .await
            .unwrap();

            let ready = preview(&db, project, true).await.unwrap();
            assert!(ready
                .candidates
                .iter()
                .any(|row| row.deadline.id == matched && row.matching_task_ids == [task.id]));
            assert!(!ready
                .candidates
                .iter()
                .any(|row| row.deadline.id == hearing));
            assert_eq!(
                apply(&db, project, matched, actor, decision(Action::Convert))
                    .await
                    .unwrap()
                    .task_id,
                Some(task.id)
            );

            let create = apply(&db, project, internal, actor, decision(Action::Convert))
                .await
                .unwrap();
            let retry = apply(&db, project, internal, actor, decision(Action::Convert))
                .await
                .unwrap();
            assert_eq!(create.task_id, retry.task_id);
            assert_eq!(create.applied_at, retry.applied_at);
            let new_task = tasks::find_by_id(&pg, create.task_id.unwrap())
                .await
                .unwrap();
            assert_eq!(
                (new_task.assignee_id, new_task.due_on),
                (Some(actor), Some(civil))
            );
            assert_eq!(new_task.title, "Verify a delivery");
            assert_eq!(
                sqlx::query_scalar::<_, String>(
                    "SELECT handoff->>'deadline_id' FROM project_task WHERE id=$1"
                )
                .bind(new_task.id)
                .fetch_one(pg.pool())
                .await
                .unwrap(),
                internal.to_string(),
            );
            assert!(matches!(
                apply(
                    &db,
                    project,
                    internal,
                    actor,
                    decision(Action::RetireSuperseded)
                )
                .await,
                Err(DeadlineError::Conflict)
            ));
            let receipt = apply(
                &db,
                project,
                finished,
                actor,
                decision(Action::RetireCompleted),
            )
            .await
            .unwrap();
            assert!(receipt.task_id.is_none());
            assert_eq!(
                tasks::list_for_project(&pg, project).await.unwrap().len(),
                2
            );
            for id in [external, hearing, invalid] {
                let before = project_deadlines::find(&db, project, id)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(apply(&db, project, id, actor, decision(Action::Convert))
                    .await
                    .is_err());
                assert_eq!(
                    project_deadlines::find(&db, project, id)
                        .await
                        .unwrap()
                        .unwrap(),
                    before
                );
                assert_eq!(before.status, "open");
            }
            let row = project_deadlines::find(&db, project, internal)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.status, "cancelled");
            assert_eq!(row.authority, "reviewed source");
            assert!(project_deadlines::reopen(&db, project, internal)
                .await
                .is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn stale_reviews_task_choices_and_retirement_selections_are_refused() {
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let project = test_support::seed_project_on_firm(&db, None, "Synthetic choices")
                .await
                .id;
            let pg = PostgresDb::application().await.unwrap();
            sqlx::query(
                "UPDATE project SET calendar_id='synthetic@group.calendar.example.com' WHERE id=$1",
            )
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
            let actor = lawyer(&pg, Some(project)).await;
            let deadline = seed(
                &pg,
                project,
                "Prepare a summary",
                actor,
                "internal",
                "internal",
            )
            .await;
            let ready = preview(&db, project, false).await.unwrap();
            assert!(ready.calendar_href.as_deref().is_some_and(
                |href| href.starts_with("https://calendar.google.com/calendar/r?cid=")
            ));
            let civil = ready
                .candidates
                .iter()
                .find(|row| row.deadline.id == deadline)
                .unwrap()
                .civil_due_on;
            let mut twins = Vec::new();
            for _ in 0..2 {
                twins.push(
                    tasks::create(
                        &pg,
                        project,
                        actor,
                        &NewProjectTask {
                            title: "Prepare a summary".into(),
                            body: None,
                            assignee_id: Some(actor),
                            due_on: Some(civil),
                            filing: None,
                        },
                    )
                    .await
                    .unwrap()
                    .id,
                );
            }

            let mut stale = decision(Action::Convert);
            stale.reviewed_updated_at = "2026-12-02T12:00:00Z".parse().unwrap();
            assert!(matches!(
                apply(&db, project, deadline, actor, stale).await,
                Err(DeadlineError::Conflict)
            ));
            let mut retire = decision(Action::RetireSuperseded);
            retire.existing_task_id = Some(twins[0]);
            assert!(matches!(
                apply(&db, project, deadline, actor, retire).await,
                Err(DeadlineError::Invalid(_))
            ));
            // Two matching Tasks need an explicit choice.
            let chosen = apply(&db, project, deadline, actor, decision(Action::Convert)).await;
            assert!(matches!(chosen, Err(DeadlineError::Invalid(_))));
            let mut unrelated = decision(Action::Convert);
            unrelated.existing_task_id = Some(Uuid::now_v7());
            assert!(matches!(
                apply(&db, project, deadline, actor, unrelated).await,
                Err(DeadlineError::Invalid(_))
            ));
            let mut chosen = decision(Action::Convert);
            chosen.existing_task_id = Some(twins[1]);
            assert_eq!(
                apply(&db, project, deadline, actor, chosen)
                    .await
                    .unwrap()
                    .task_id,
                Some(twins[1])
            );
        })
        .await;
    }
}
