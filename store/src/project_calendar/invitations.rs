//! Project defaults and explicit choices scoped to an event on the recorded calendar.
use super::{
    eligible_roster, load_rosters, sync_db, CalendarPurpose, Project, ProjectCalendarError,
};
use crate::postgres::PostgresDb;
use cloud::calendar::ProjectGuestPolicy;
use std::collections::BTreeMap;
use uuid::Uuid;

pub async fn invitation_policy(
    db: &PostgresDb,
    project: &Project,
) -> Result<ProjectGuestPolicy, ProjectCalendarError> {
    let invite_staff =
        sqlx::query_scalar("SELECT calendar_invite_staff FROM project WHERE id = $1")
            .bind(project.id)
            .fetch_one(db.pool())
            .await
            .map_err(sync_db)?;
    let overrides = sqlx::query_as::<_, (String, Vec<Uuid>)>(
        "SELECT event_id, staff FROM project_calendar_guest_override WHERE project_id = $1 AND calendar_id = $2")
        .bind(project.id).bind(&project.calendar_id).fetch_all(db.pool()).await.map_err(sync_db)?
        .into_iter().collect();
    Ok(ProjectGuestPolicy {
        invite_staff,
        overrides,
    })
}

pub async fn set_invite_staff(
    db: &PostgresDb,
    project_id: Uuid,
    enabled: bool,
) -> Result<(), ProjectCalendarError> {
    sqlx::query("UPDATE project SET calendar_invite_staff = $2 WHERE id = $1")
        .bind(project_id)
        .bind(enabled)
        .execute(db.pool())
        .await
        .map_err(sync_db)?;
    Ok(())
}

pub async fn invitation_candidates(
    db: &PostgresDb,
    project: &Project,
) -> Result<BTreeMap<Uuid, String>, ProjectCalendarError> {
    let Some(firm) = project.firm_id else {
        return Ok(BTreeMap::new());
    };
    let Some(owner) = crate::firms::calendar_owner(firm).await.map_err(sync_db)? else {
        return Ok(BTreeMap::new());
    };
    let rows = load_rosters(db, &[project.id])
        .await?
        .remove(&project.id)
        .unwrap_or_default();
    Ok(eligible_roster(rows, &owner, CalendarPurpose::Access)?.0)
}

pub async fn set_guest_override(
    db: &PostgresDb,
    project: &Project,
    event: &str,
    staff: Option<&[Uuid]>,
) -> Result<(), ProjectCalendarError> {
    let calendar = project
        .calendar_id
        .as_deref()
        .ok_or(ProjectCalendarError::NotFound)?;
    if let Some(staff) = staff {
        let mut staff = staff.to_vec();
        staff.sort_unstable();
        staff.dedup();
        let eligible = invitation_candidates(db, project).await?;
        if staff.iter().any(|id| !eligible.contains_key(id)) {
            return Err(sync_db("Choose eligible Project staff"));
        }
        sqlx::query("INSERT INTO project_calendar_guest_override(project_id, calendar_id, event_id, staff)
            VALUES ($1,$2,$3,$4) ON CONFLICT (project_id, calendar_id, event_id) DO UPDATE SET staff = EXCLUDED.staff
            WHERE project_calendar_guest_override.staff IS DISTINCT FROM EXCLUDED.staff")
            .bind(project.id).bind(calendar).bind(event).bind(staff).execute(db.pool()).await.map_err(sync_db)?;
    } else {
        sqlx::query("DELETE FROM project_calendar_guest_override WHERE project_id=$1 AND calendar_id=$2 AND event_id=$3")
            .bind(project.id).bind(calendar).bind(event).execute(db.pool()).await.map_err(sync_db)?;
    }
    Ok(())
}
