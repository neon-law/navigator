//! One participant's Project Calendar access within one authorized Firm.

use cloud::calendar::{CalendarRole, CalendarService};
use serde::Serialize;
use uuid::Uuid;

use super::{
    eligible_roster, ensure_direct_reader_grant, load_rosters, lock_writes, sync_db,
    verify_private_calendar, CalendarPurpose, ProjectCalendarError,
};
use crate::postgres::PostgresDb;

/// Project coordinates visible to an authorized Firm calendar administrator.
#[derive(Debug)]
pub struct Assignment {
    pub project_id: Uuid,
}

/// List this Person's open Project assignments inside the Firm.
///
/// # Errors
/// Returns a database error if assignments cannot be read.
pub async fn participant_calendar_assignments(
    firm_id: Uuid,
    person_id: Uuid,
    project_code: Option<&str>,
) -> Result<Vec<Assignment>, ProjectCalendarError> {
    let db = PostgresDb::application().await.map_err(sync_db)?;
    let projects = sqlx::query_scalar(
        "SELECT p.id
         FROM project p JOIN person_project_role r ON r.project_id = p.id
         WHERE p.firm_id = $1 AND r.person_id = $2 AND p.status = 'open'
         AND NOT r.is_client_dri AND r.participation <> ALL($3::text[])
         AND ($4::text IS NULL OR p.code = $4)
         ORDER BY p.code",
    )
    .bind(firm_id)
    .bind(person_id)
    .bind(crate::projects::PARTICIPATION_CLIENT_SIDE)
    .bind(project_code)
    .fetch_all(db.pool())
    .await
    .map_err(sync_db)?;
    Ok(projects
        .into_iter()
        .map(|project_id| Assignment { project_id })
        .collect())
}

#[derive(Debug, Serialize)]
pub struct ParticipantCalendarAccess {
    project: String,
    calendar_id: Option<String>,
    assigned_role: String,
    eligibility: String,
    managed_grant: Option<bool>,
    provider_role: Option<&'static str>,
    provider_access: &'static str,
    apply_outcome: Option<&'static str>,
}

/// Read assignment, eligibility, the managed grant, and provider ACL evidence.
/// An explicit apply quietly grants and verifies access to this calendar only.
///
/// # Errors
/// Returns an error when roster or grant evidence cannot be read.
pub async fn participant_calendar_access(
    firm_id: Uuid,
    person_id: Uuid,
    assignment: Assignment,
    calendar: Option<&dyn CalendarService>,
    apply: bool,
) -> Result<ParticipantCalendarAccess, ProjectCalendarError> {
    let _write_lock = if apply {
        lock_writes(assignment.project_id).await.map_err(sync_db)?
    } else {
        None
    };
    let db = PostgresDb::application().await.map_err(sync_db)?;
    let mut row = current_assignment(&db, assignment.project_id, firm_id, person_id, apply).await?;
    let owner = crate::firms::calendar_owner(firm_id)
        .await
        .map_err(sync_db)?;
    let Some(owner) = owner else {
        return Ok(row);
    };
    let (desired, eligibility) =
        assignment_eligibility(&db, firm_id, assignment.project_id, person_id, &owner).await?;
    row.eligibility = eligibility;
    let Some(email) = desired.get(&person_id) else {
        return Ok(row);
    };
    row.eligibility = "eligible".into();
    let Some(id) = row
        .calendar_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
    else {
        row.provider_access = "calendar_unrecorded";
        return Ok(row);
    };
    row.managed_grant = Some(managed_grant(&db, assignment.project_id, firm_id, id, email).await?);
    let Some(calendar) = calendar else {
        row.provider_access = "provider_unavailable";
        return Ok(row);
    };
    if verify_private_calendar(calendar, &row.project, id)
        .await
        .is_err()
    {
        row.provider_access = "calendar_unverified";
        return Ok(row);
    }
    let Ok(mut members) = calendar.members(id).await else {
        row.provider_access = "acl_unavailable";
        return Ok(row);
    };
    if apply {
        let already_shared = members
            .iter()
            .any(|member| member.email.eq_ignore_ascii_case(email));
        if calendar.verify_workspace_member(email).await.is_err() {
            row.provider_access = "workspace_member_unverified";
            return Ok(row);
        }
        ensure_direct_reader_grant(
            &db,
            calendar,
            assignment.project_id,
            firm_id,
            id,
            email,
            already_shared,
        )
        .await?;
        if !calendar.ensure_reader_calendar(id, email).await? {
            row.provider_access = "reader_unverified";
            return Ok(row);
        }
        members = calendar.members(id).await?;
        row.managed_grant =
            Some(managed_grant(&db, assignment.project_id, firm_id, id, email).await?);
        row.apply_outcome = Some("verified");
    }
    let role = members
        .iter()
        .find(|member| member.email.eq_ignore_ascii_case(email));
    row.provider_role = role.map(|member| match member.role {
        CalendarRole::FreeBusyReader => "free_busy_reader",
        CalendarRole::Reader => "reader",
        CalendarRole::Writer => "writer",
        CalendarRole::Owner => "owner",
    });
    row.provider_access = if row.apply_outcome == Some("verified") {
        "reader_verified"
    } else if role.is_some() {
        "acl_present"
    } else {
        "no_direct_acl"
    };
    Ok(row)
}

async fn assignment_eligibility(
    db: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
    person_id: Uuid,
    owner: &str,
) -> Result<(std::collections::BTreeMap<Uuid, String>, String), ProjectCalendarError> {
    let mut rosters = load_rosters(db, &[project_id]).await?;
    let approved = super::firm_approved_email_domain(db, firm_id).await?;
    let (desired, evidence) = eligible_roster(
        rosters.remove(&project_id).unwrap_or_default(),
        owner,
        approved.as_deref(),
        CalendarPurpose::Access,
    )?;
    let eligibility = evidence
        .into_iter()
        .find(|evidence| evidence.person_id == person_id)
        .map_or_else(
            || "assignment_not_eligible".into(),
            |evidence| evidence.access,
        );
    Ok((desired, eligibility))
}

async fn current_assignment(
    db: &PostgresDb,
    project_id: Uuid,
    firm_id: Uuid,
    person_id: Uuid,
    apply: bool,
) -> Result<ParticipantCalendarAccess, ProjectCalendarError> {
    let (project, calendar_id, assigned_role) =
        sqlx::query_as::<_, (String, Option<String>, String)>(
            "SELECT p.code, p.calendar_id, r.participation
         FROM project p JOIN person_project_role r ON r.project_id = p.id
         WHERE p.id = $1 AND p.firm_id = $2 AND p.status = 'open' AND r.person_id = $3
         AND NOT r.is_client_dri AND r.participation <> ALL($4::text[])",
        )
        .bind(project_id)
        .bind(firm_id)
        .bind(person_id)
        .bind(crate::projects::PARTICIPATION_CLIENT_SIDE)
        .fetch_optional(db.pool())
        .await
        .map_err(sync_db)?
        .ok_or(ProjectCalendarError::NotFound)?;
    Ok(ParticipantCalendarAccess {
        project,
        calendar_id,
        assigned_role,
        eligibility: "firm_calendar_unconfigured".into(),
        managed_grant: None,
        provider_role: None,
        provider_access: "not_checked",
        apply_outcome: apply.then_some("blocked"),
    })
}

impl ParticipantCalendarAccess {
    /// The provider confirmed read access after a scoped reconciliation.
    #[must_use]
    pub fn verified(&self) -> bool {
        self.apply_outcome == Some("verified")
    }
}

async fn managed_grant(
    db: &PostgresDb,
    project_id: Uuid,
    firm_id: Uuid,
    calendar_id: &str,
    email: &str,
) -> Result<bool, ProjectCalendarError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM project_calendar_grant
         WHERE project_id = $1 AND firm_id = $2 AND calendar_id = $3 AND email = $4)",
    )
    .bind(project_id)
    .bind(firm_id)
    .bind(calendar_id)
    .bind(email)
    .fetch_one(db.pool())
    .await
    .map_err(sync_db)
}
