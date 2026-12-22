//! Project defaults and explicit choices scoped to an event on the recorded calendar.
use super::{
    eligible_roster, firm_approved_email_domain, load_rosters, sync_db, CalendarPurpose,
    GuestRoster, Project, ProjectCalendarError,
};
use crate::postgres::PostgresDb;
use cloud::calendar::ProjectGuestPolicy;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub async fn invitation_policy(
    db: &PostgresDb,
    project: &Project,
) -> Result<ProjectGuestPolicy, ProjectCalendarError> {
    let invite_participants =
        sqlx::query_scalar("SELECT calendar_invite_participants FROM project WHERE id = $1")
            .bind(project.id)
            .fetch_one(db.pool())
            .await
            .map_err(sync_db)?;
    let overrides = sqlx::query_as::<_, (String, Vec<Uuid>)>(
        "SELECT event_id, person_ids FROM project_calendar_guest_override WHERE project_id = $1 AND calendar_id = $2")
        .bind(project.id).bind(&project.calendar_id).fetch_all(db.pool()).await.map_err(sync_db)?
        .into_iter().collect();
    let matter_invitees = sqlx::query_scalar::<_, Uuid>(
        "SELECT r.person_id FROM person_project_role r JOIN person p ON p.id = r.person_id
         WHERE r.project_id = $1 AND p.calendar_matter_invites",
    )
    .bind(project.id)
    .fetch_all(db.pool())
    .await
    .map_err(sync_db)?
    .into_iter()
    .collect();
    Ok(ProjectGuestPolicy {
        invite_participants,
        overrides,
        matter_invitees,
    })
}

/// Whether a person asked for an invitation to every event on the matters they work.
pub async fn matter_invites(
    db: &PostgresDb,
    person_id: Uuid,
) -> Result<bool, ProjectCalendarError> {
    Ok(
        sqlx::query_scalar("SELECT calendar_matter_invites FROM person WHERE id = $1")
            .bind(person_id)
            .fetch_optional(db.pool())
            .await
            .map_err(sync_db)?
            .unwrap_or(false),
    )
}

/// The person's own choice, from their profile: an invitation to every event on every matter they work, now and
/// later, timed and all-day, tasks included.
pub async fn set_matter_invites(
    db: &PostgresDb,
    person_id: Uuid,
    enabled: bool,
) -> Result<(), ProjectCalendarError> {
    sqlx::query("UPDATE person SET calendar_matter_invites = $2 WHERE id = $1")
        .bind(person_id)
        .bind(enabled)
        .execute(db.pool())
        .await
        .map_err(sync_db)?;
    Ok(())
}

pub async fn set_invite_participants(
    db: &PostgresDb,
    project_id: Uuid,
    enabled: bool,
) -> Result<(), ProjectCalendarError> {
    sqlx::query("UPDATE project SET calendar_invite_participants = $2 WHERE id = $1")
        .bind(project_id)
        .bind(enabled)
        .execute(db.pool())
        .await
        .map_err(sync_db)?;
    Ok(())
}

pub(crate) async fn invitation_guest_roster(
    db: &PostgresDb,
    project: &Project,
) -> Result<GuestRoster, ProjectCalendarError> {
    let Some(firm) = project.firm_id else {
        return Ok(GuestRoster::default());
    };
    let Some(owner) = crate::firms::calendar_owner(firm).await.map_err(sync_db)? else {
        return Ok(GuestRoster::default());
    };
    let rows = load_rosters(db, &[project.id])
        .await?
        .remove(&project.id)
        .unwrap_or_default();
    let assigned = rows.iter().map(|row| row.0).collect::<BTreeSet<_>>();
    let approved = firm_approved_email_domain(db, firm).await?;
    let (eligible, report) =
        eligible_roster(rows, &owner, approved.as_deref(), CalendarPurpose::Access)?;
    let gaps = report
        .into_iter()
        .filter(|row| row.access != "pending" && row.access != "verified")
        .map(|row| (row.person_id, row.access))
        .collect();
    Ok(GuestRoster {
        eligible,
        assigned,
        gaps,
    })
}

pub async fn invitation_candidates(
    db: &PostgresDb,
    project: &Project,
) -> Result<BTreeMap<Uuid, String>, ProjectCalendarError> {
    Ok(invitation_guest_roster(db, project).await?.eligible)
}

/// Firm-side participants who cannot receive a Project Calendar invitation, with the closed gap slug.
pub async fn invitation_gaps(
    db: &PostgresDb,
    project: &Project,
) -> Result<BTreeMap<Uuid, String>, ProjectCalendarError> {
    Ok(invitation_guest_roster(db, project).await?.gaps)
}

pub async fn set_guest_override(
    db: &PostgresDb,
    project: &Project,
    event: &str,
    participants: Option<&[Uuid]>,
) -> Result<(), ProjectCalendarError> {
    let calendar = project
        .calendar_id
        .as_deref()
        .ok_or(ProjectCalendarError::NotFound)?;
    if let Some(participants) = participants {
        let mut participants = participants.to_vec();
        participants.sort_unstable();
        participants.dedup();
        let roster = invitation_guest_roster(db, project).await?;
        if let Some(id) = participants
            .iter()
            .find(|id| !roster.eligible.contains_key(id))
        {
            let reason = roster
                .gaps
                .get(id)
                .cloned()
                .unwrap_or_else(|| "outside_firm_workspace".into());
            return Err(ProjectCalendarError::IneligibleGuest {
                person_id: *id,
                reason,
            });
        }
        sqlx::query("INSERT INTO project_calendar_guest_override(project_id, calendar_id, event_id, person_ids)
            VALUES ($1,$2,$3,$4) ON CONFLICT (project_id, calendar_id, event_id) DO UPDATE SET person_ids = EXCLUDED.person_ids
            WHERE project_calendar_guest_override.person_ids IS DISTINCT FROM EXCLUDED.person_ids")
            .bind(project.id).bind(calendar).bind(event).bind(participants).execute(db.pool()).await.map_err(sync_db)?;
    } else {
        sqlx::query("DELETE FROM project_calendar_guest_override WHERE project_id=$1 AND calendar_id=$2 AND event_id=$3")
            .bind(project.id).bind(calendar).bind(event).execute(db.pool()).await.map_err(sync_db)?;
    }
    Ok(())
}

/// The open matters with a recorded calendar that a person works firm-side, to refresh after they change their
/// invitation choice.
pub async fn open_calendar_matters(
    db: &PostgresDb,
    person_id: Uuid,
) -> Result<Vec<Uuid>, ProjectCalendarError> {
    sqlx::query_scalar(
        "SELECT pr.id FROM person_project_role r JOIN project pr ON pr.id = r.project_id
         WHERE r.person_id = $1 AND pr.status = 'open' AND pr.calendar_id IS NOT NULL
           AND NOT r.is_client_dri AND r.participation <> ALL($2::text[])
         ORDER BY pr.id",
    )
    .bind(person_id)
    .bind(crate::projects::PARTICIPATION_CLIENT_SIDE)
    .fetch_all(db.pool())
    .await
    .map_err(sync_db)
}

/// The person's own choice, from their profile. Honored only on a simulated-matters deployment, where it removes
/// their Project Calendar access, event invitations, and Project Slack channel membership on the next reconcile.
pub async fn set_simulated_matters_hidden(
    db: &PostgresDb,
    person_id: Uuid,
    hidden: bool,
) -> Result<(), ProjectCalendarError> {
    sqlx::query("UPDATE person SET simulated_matters_hidden = $2 WHERE id = $1")
        .bind(person_id)
        .bind(hidden)
        .execute(db.pool())
        .await
        .map_err(sync_db)?;
    Ok(())
}
