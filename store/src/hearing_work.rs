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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;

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
                "INSERT INTO person_project_role (person_id,project_id,participation) VALUES ($1,$2,'lawyer')",
            )
            .bind(id)
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        }
        id
    }

    async fn hearing(pg: &PostgresDb, project: Uuid, owner: Uuid) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO project_deadlines
             (id, project_id, title, owner_person_id, due_at, authority_kind, authority, source,
              status, calendar_role, category, hearing, inserted_at, updated_at)
             VALUES ($1,$2,'Synthetic status conference',$3,'2030-01-01T20:00:00Z','court_order',
              'Synthetic scheduling order','synthetic review','open','firm','hearing',
              '{\"duration_minutes\": 45}','2026-12-01T12:00:00Z','2026-12-01T12:00:00Z')",
        )
        .bind(id)
        .bind(project)
        .bind(owner)
        .execute(pg.pool())
        .await
        .unwrap();
        id
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One Hearing is walked from objectives through its outcome report.
    async fn a_hearing_is_prepared_by_its_responsible_lawyer_and_reported_by_whoever_appears() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let project = test_support::seed_project_on_firm(&db, None, "Synthetic hearing")
                .await
                .id;
            let pg = PostgresDb::application().await.unwrap();
            let owner = lawyer(&pg, Some(project)).await;
            let substitute = lawyer(&pg, Some(project)).await;
            let second_chair = lawyer(&pg, Some(project)).await;
            let outsider = lawyer(&pg, None).await;
            let deadline = hearing(&pg, project, owner).await;
            let before: DateTime<Utc> = "2029-12-31T20:00:00Z".parse().unwrap();
            let started: DateTime<Utc> = "2030-01-01T20:00:00Z".parse().unwrap();
            let lines = || vec![" Confirm the trial date ".to_owned()];

            assert!(matches!(
                objectives(&pg, project, deadline, substitute, lines(), before, false).await,
                Err(Error::Forbidden)
            ));
            assert!(matches!(
                objectives(&pg, project, Uuid::now_v7(), owner, lines(), before, false).await,
                Err(Error::NotFound)
            ));
            assert!(matches!(
                objectives(&pg, project, deadline, owner, Vec::new(), before, false).await,
                Err(Error::Invalid("write one to three objectives"))
            ));
            assert!(matches!(
                objectives(&pg, project, deadline, owner, lines(), started, false).await,
                Err(Error::Invalid("objectives close when the hearing starts"))
            ));
            let preview = objectives(&pg, project, deadline, owner, lines(), before, true)
                .await
                .unwrap();
            assert_eq!(preview.objectives, ["Confirm the trial date"]);
            assert!(read(&pg, &[deadline]).await.unwrap().is_empty());
            objectives(&pg, project, deadline, owner, lines(), before, false)
                .await
                .unwrap();
            let saved = read(&pg, &[deadline]).await.unwrap();
            assert_eq!(saved[&deadline].objectives, ["Confirm the trial date"]);
            assert!(activity(&pg, project).await.unwrap().is_empty());

            let offer_id = Uuid::now_v7();
            let offer = |offer_id, substitute| CoverageAction::Offer {
                offer_id,
                substitute,
            };
            let act = |actor, action, now| coverage(&pg, project, deadline, actor, action, now);
            assert!(matches!(
                act(substitute, offer(offer_id, second_chair), before).await,
                Err(Error::Forbidden)
            ));
            assert!(matches!(
                act(owner, offer(offer_id, owner), before).await,
                Err(Error::Forbidden)
            ));
            assert!(matches!(
                act(owner, offer(offer_id, outsider), before).await,
                Err(Error::NotFound)
            ));
            assert!(matches!(
                act(owner, offer(Uuid::nil(), substitute), before).await,
                Err(Error::Invalid("the coverage offer requires an ID"))
            ));
            assert!(matches!(
                act(owner, offer(offer_id, substitute), started).await,
                Err(Error::Invalid("coverage closes when the hearing starts"))
            ));
            for _ in 0..2 {
                let offered = act(owner, offer(offer_id, substitute), before)
                    .await
                    .unwrap();
                assert_eq!(offered.coverage.len(), 1);
                assert_eq!(offered.coverage[0].accepted_at, None);
            }
            assert!(matches!(
                act(owner, offer(offer_id, second_chair), before).await,
                Err(Error::Invalid("the coverage offer ID is already in use"))
            ));

            let accept = |offer_id| CoverageAction::Accept { offer_id };
            assert!(matches!(
                act(substitute, accept(Uuid::now_v7()), before).await,
                Err(Error::Invalid("the proposed coverage is no longer current"))
            ));
            assert!(matches!(
                act(second_chair, accept(offer_id), before).await,
                Err(Error::Forbidden)
            ));
            for _ in 0..2 {
                let accepted = act(substitute, accept(offer_id), before).await.unwrap();
                assert_eq!(accepted.coverage[0].accepted_at, Some(before));
            }
            let saved = read(&pg, &[deadline]).await.unwrap();
            assert_eq!(saved[&deadline].coverage[0].substitute, substitute);

            let revision = |calendar_sequence| HearingRevision {
                starts_at: started.fixed_offset(),
                calendar_sequence,
            };
            let prepared = |source_document_id| BriefInput {
                source_document_id,
                department: Some(" Department 7 ".into()),
                ..BriefInput::default()
            };
            let source = Uuid::now_v7();
            let briefed = |actor, revision, input, now| {
                brief(&pg, project, deadline, actor, revision, input, now)
            };
            assert!(matches!(
                briefed(owner, revision(None), prepared(Uuid::nil()), before).await,
                Err(Error::Invalid(
                    "select a Project source document for the hearing brief"
                ))
            ));
            assert!(matches!(
                briefed(substitute, revision(None), prepared(source), before).await,
                Err(Error::Forbidden)
            ));
            assert!(matches!(
                briefed(owner, revision(None), prepared(source), started).await,
                Err(Error::Invalid(
                    "the hearing brief closes when the hearing starts"
                ))
            ));
            assert!(matches!(
                briefed(owner, revision(Some(4)), prepared(source), before).await,
                Err(Error::Invalid("reload the Hearing before saving the brief"))
            ));
            for _ in 0..2 {
                let saved = briefed(owner, revision(None), prepared(source), before)
                    .await
                    .unwrap();
                let details = saved.brief.unwrap().details;
                assert_eq!(details.department.as_deref(), Some("Department 7"));
            }

            // Accepted coverage makes the substitute the lawyer who reports the appearance.
            let after = started + chrono::Duration::hours(1);
            let next = (started + chrono::Duration::days(30)).fixed_offset();
            let outcome = |order: &str| ReportInput {
                mode: HearingMode::Remote,
                appearances: "Counsel for both parties appeared remotely.".into(),
                results: vec![hearing_work::ObjectiveResult::Met],
                order: order.into(),
                next_at: Some(next),
            };
            let reported = |actor, input, now, dry_run| {
                report(
                    &pg,
                    project,
                    deadline,
                    actor,
                    input,
                    chrono_tz::UTC,
                    now,
                    dry_run,
                )
            };
            assert!(matches!(
                reported(owner, outcome("Trial date confirmed."), after, false).await,
                Err(Error::Forbidden)
            ));
            assert!(matches!(
                reported(substitute, outcome("Trial date confirmed."), before, false).await,
                Err(Error::Invalid("file the outcome after the hearing starts"))
            ));
            assert!(matches!(
                reported(substitute, outcome(" "), after, false).await,
                Err(Error::Invalid("record what the court ordered"))
            ));
            let preview = reported(substitute, outcome("Trial date confirmed."), after, true)
                .await
                .unwrap();
            let preview = preview.report.unwrap();
            assert_eq!(preview.filed_by, substitute);
            assert_eq!(preview.next_proposal_id, None);
            assert!(activity(&pg, project).await.unwrap().is_empty());
            for _ in 0..2 {
                let filed = reported(substitute, outcome("Trial date confirmed."), after, false)
                    .await
                    .unwrap();
                let filed = filed.report.unwrap();
                assert_eq!(filed.filed_at, after);
                let proposed: Vec<Uuid> =
                    sqlx::query_scalar("SELECT id FROM deadline_proposal WHERE project_id=$1")
                        .bind(project)
                        .fetch_all(pg.pool())
                        .await
                        .unwrap();
                assert_eq!(proposed, [filed.next_proposal_id.unwrap()]);
            }
            assert!(matches!(
                reported(substitute, outcome("Trial date vacated."), after, false).await,
                Err(Error::Invalid("this hearing already has an outcome report"))
            ));
            assert_eq!(activity(&pg, project).await.unwrap(), [after]);
            assert!(matches!(
                act(owner, offer(Uuid::now_v7(), second_chair), before).await,
                Err(Error::Invalid("coverage closes when the hearing starts"))
            ));
        })
        .await;
    }
}
