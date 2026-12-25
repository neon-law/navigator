//! Provision a private Project Calendar and reconcile assigned Workspace members.
//!
//! The provider derives the calendar name from the Project code, keeping
//! client names out of the Firm's calendar list. The id is recorded as
//! `project.calendar_id` before sharing, so a partial failure can resume
//! against the same calendar.
//!
//! Setup and cleanup verify the recorded id against the expected Project name
//! and owning account. A missing or mismatched calendar requires review.
//!
//! Firm-side participants receive read access. Navigator writes Deadline
//! events through the delegated Calendar owner. A client books through the
//! Project's `booking_url`. The DBOS job tracks the direct grants it creates
//! and preserves other Google Calendar grants.

mod invitations;
use invitations::invitation_guest_roster;
pub use invitations::{
    invitation_candidates, invitation_gaps, invitation_policy, matter_invites,
    open_calendar_matters, set_guest_override, set_invite_participants, set_matter_invites,
    set_simulated_matters_hidden,
};
mod retirement;
pub use retirement::confirm_archived_calendars;
mod participant_access;
pub use participant_access::{
    participant_calendar_access, participant_calendar_assignments, ParticipantCalendarAccess,
};

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use cloud::calendar::{CalendarError, CalendarRole, CalendarService};

use crate::application_store::ApplicationStore;
use crate::persons::Role;
use crate::projects::{self, Project, ProjectCommandError};

/// What one calendar pass did, as a closed slug a door reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarOutcome {
    /// This pass created the calendar and recorded its id.
    Created,
    /// This pass found an unrecorded calendar named for the Project and
    /// recorded its id.
    Adopted,
    /// The recorded calendar matches the Project name and owner.
    Present,
    /// The matter is closed: writers were made readers and the booking link
    /// was cleared.
    ReadOnly,
    /// The recorded id cannot be verified as this Project's calendar. An
    /// operator reviews the link before another calendar can be provisioned.
    RecordedResourceMissing,
}

impl CalendarOutcome {
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Adopted => "adopted",
            Self::Present => "present",
            Self::ReadOnly => "read_only",
            Self::RecordedResourceMissing => "recorded_resource_missing",
        }
    }
}

/// A calendar pass's outcome and how many people it changed. Counts only:
/// addresses stay inside the pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarReport {
    pub outcome: CalendarOutcome,
    pub calendar_id: Option<String>,
    /// People newly shared as readers or whose writer grant became a reader grant.
    pub changed: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ProjectCalendarError {
    #[error("no matter with that id")]
    NotFound,
    #[error("calendar: {0}")]
    Calendar(#[from] CalendarError),
    #[error("Calendar readback failed for Person {person_id}: {source}")]
    Participant {
        person_id: Uuid,
        #[source]
        source: CalendarError,
    },
    #[error("{0}")]
    Command(#[from] ProjectCommandError),
    #[error("database: {0}")]
    Db(String),
    #[error("{reason}")]
    IneligibleGuest { person_id: Uuid, reason: String },
}

/// A cross-replica Calendar write lane. Dropping it releases the transaction lock.
pub struct CalendarWriteLock {
    _transaction: sqlx::Transaction<'static, sqlx::Postgres>,
}

/// Lock Calendar writes for one Project when PostgreSQL is configured.
/// # Errors
/// Returns an error when the configured database or the write lane is unavailable.
pub async fn lock_writes(
    project_id: Uuid,
) -> Result<Option<CalendarWriteLock>, crate::postgres::PostgresError> {
    use crate::postgres::{PostgresDb, PostgresError};
    let db = PostgresDb::application().await?;
    let mut transaction = db
        .pool()
        .begin()
        .await
        .map_err(|_| PostgresError::Connection)?;
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *transaction)
        .await
        .map_err(|_| PostgresError::Connection)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('project_calendar'), hashtext($1))")
        .bind(project_id.to_string())
        .execute(&mut *transaction)
        .await
        .map_err(|_| PostgresError::Connection)?;
    Ok(Some(CalendarWriteLock {
        _transaction: transaction,
    }))
}

/// Create or adopt the Project's calendar. A closed or archived matter is
/// made read-only instead.
///
/// # Errors
/// A store or provider failure.
pub async fn ensure(
    application_store: &ApplicationStore,
    project_id: Uuid,
    calendar: &dyn CalendarService,
) -> Result<CalendarReport, ProjectCalendarError> {
    let project = find(application_store, project_id).await?;
    if project.status != "open" {
        return close(application_store, project_id, calendar).await;
    }
    let timezone = projects::calendar_timezone(application_store, &project)
        .await
        .map_err(|error| ProjectCalendarError::Db(error.to_string()))?;
    let mut report = calendar_plan(&project, calendar).await?;
    if report.outcome == CalendarOutcome::RecordedResourceMissing {
        return Ok(report);
    }
    let id = if let Some(id) = &report.calendar_id {
        id.clone()
    } else {
        let id = calendar
            .create_calendar(&project.code, timezone.name())
            .await?
            .id;
        report.calendar_id = Some(id.clone());
        id
    };
    if report.outcome != CalendarOutcome::Present {
        projects::set_calendar_id(application_store, project_id, &id)
            .await?
            .ok_or(ProjectCalendarError::NotFound)?;
    }
    if report.outcome != CalendarOutcome::Created {
        calendar
            .reconcile_calendar_timezone(&project.code, &id, timezone.name())
            .await?;
    }
    Ok(report)
}

/// Plan calendar provisioning with provider reads only.
pub async fn preview_ensure(
    db: &ApplicationStore,
    project_id: Uuid,
    calendar: &dyn CalendarService,
) -> Result<CalendarReport, ProjectCalendarError> {
    calendar_plan(&find(db, project_id).await?, calendar).await
}

async fn calendar_plan(
    project: &Project,
    calendar: &dyn CalendarService,
) -> Result<CalendarReport, ProjectCalendarError> {
    let (calendar_id, mut outcome) = if project.status != "open" {
        (configured(project), CalendarOutcome::ReadOnly)
    } else if let Some(id) = configured(project) {
        (Some(id), CalendarOutcome::Present)
    } else {
        match calendar.find_calendar(&project.code).await? {
            Some(found) => (Some(found.id), CalendarOutcome::Adopted),
            None => (None, CalendarOutcome::Created),
        }
    };
    if let Some(id) = &calendar_id {
        if !calendar
            .recorded_calendar_matches(&project.code, id)
            .await?
        {
            outcome = CalendarOutcome::RecordedResourceMissing;
        }
    }
    Ok(CalendarReport {
        outcome,
        calendar_id,
        changed: 0,
    })
}

/// Open Projects and recorded calendars whose Firm has a Workspace calendar owner.
pub async fn membership_candidates() -> Result<Vec<Uuid>, ProjectCalendarError> {
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(sync_db)?;
    crate::firms::calendar_owners_query()
        .push(
            "SELECT p.id FROM project p JOIN calendar_owners c ON c.firm_id = p.firm_id
               WHERE c.owner IS NOT NULL AND (p.status = 'open' OR p.calendar_id ~ '[^[:space:]]')
               ORDER BY p.firm_id, p.id",
        )
        .build_query_scalar()
        .fetch_all(db.pool())
        .await
        .map_err(sync_db)
}

async fn verify_private_calendar(
    calendar: &dyn CalendarService,
    code: &str,
    calendar_id: &str,
) -> Result<(), ProjectCalendarError> {
    if !calendar
        .recorded_calendar_matches(code, calendar_id)
        .await?
    {
        return Err(CalendarError::Api {
            action: "verifying Project Calendar ownership",
            status: 404,
        }
        .into());
    }
    calendar.verify_private_acl(calendar_id).await?;
    Ok(())
}

/// Preserve every observed event revision on the verified private calendar.
pub async fn backup_events(
    application_store: &ApplicationStore,
    project_id: Uuid,
    calendar: &dyn CalendarService,
) -> Result<u64, ProjectCalendarError> {
    let project = find(application_store, project_id).await?;
    let firm_id = project
        .firm_id
        .ok_or_else(|| ProjectCalendarError::Db("Project Firm is missing".into()))?;
    let Some(calendar_id) = configured(&project) else {
        return Ok(0);
    };
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(sync_db)?;
    let Some(owner) = crate::firms::calendar_owner(firm_id)
        .await
        .map_err(sync_db)?
    else {
        return Ok(0);
    };
    if retirement::finish_missing(&db, project_id, firm_id, &calendar_id, &owner, calendar).await? {
        return Ok(0);
    }
    verify_private_calendar(calendar, &project.code, &calendar_id).await?;
    let mut events = calendar.event_backups(&calendar_id).await?;
    let closed = matches!(project.status.as_str(), "closed" | "archived");
    let inventory = closed.then(|| retirement::Inventory::capture(&mut events));
    let mut resources = Vec::with_capacity(events.len());
    let mut etags = Vec::with_capacity(events.len());
    let mut bodies = Vec::with_capacity(events.len());
    for event in events {
        resources.push(event.href);
        etags.push(event.etag);
        bodies.push(event.ics);
    }
    let (inserted, complete) = sqlx::query_as::<_, (i64, bool)>(
        "WITH incoming AS (SELECT * FROM unnest($4::text[], $5::text[], $6::text[]) AS e(href,etag,ics)),
         saved AS (INSERT INTO project_calendar_event_backup (project_id,firm_id,calendar_id,resource_href,etag,ics)
                   SELECT $1,$2,$3,href,etag,ics FROM incoming ON CONFLICT DO NOTHING RETURNING 1),
         existing AS (SELECT 1 FROM incoming i JOIN project_calendar_event_backup b
                      ON (b.project_id,b.firm_id,b.calendar_id,b.resource_href,b.etag,b.ics)=($1,$2,$3,i.href,i.etag,i.ics))
         SELECT count(*), count(*)+(SELECT count(*) FROM existing)=(SELECT count(*) FROM incoming) FROM saved",
    )
    .bind(project_id).bind(firm_id).bind(&calendar_id)
    .bind(&resources).bind(&etags).bind(&bodies)
    .fetch_one(db.pool()).await.map_err(sync_db)?;
    if !complete {
        return Err(CalendarError::InvalidEventBackup.into());
    }
    if let Some(inventory) = inventory {
        retirement::retire(
            &db,
            &project,
            firm_id,
            &calendar_id,
            &owner,
            &inventory,
            calendar,
        )
        .await?;
    }
    u64::try_from(inserted).map_err(sync_db)
}

/// The Project Calendar's events as last backed up, for the matter Timeline: each resource's latest revision, without
/// cancelled events or the events Navigator mirrors from a Deadline or Task, which the Timeline already shows.
///
/// # Errors
/// The read fails.
pub async fn recorded_events(
    pg: &crate::postgres::PostgresDb,
    project_id: Uuid,
) -> Result<Vec<model::ics::IcsEvent>, sqlx::Error> {
    let (revisions, mirrored): (Vec<String>, Vec<String>) = (
        sqlx::query_scalar(
            "SELECT DISTINCT ON (calendar_id, resource_href) ics FROM project_calendar_event_backup
             WHERE project_id=$1 ORDER BY calendar_id, resource_href, backed_up_at DESC, etag DESC",
        )
        .bind(project_id)
        .fetch_all(pg.pool())
        .await?,
        sqlx::query_scalar("SELECT event_id FROM project_calendar_event_link WHERE project_id=$1")
            .bind(project_id)
            .fetch_all(pg.pool())
            .await?,
    );
    // Google's iCalendar UID for an event it created is the event id at `google.com`.
    let mirror = |uid: &str| {
        mirrored
            .iter()
            .any(|id| uid.split('@').next() == Some(id.as_str()))
    };
    Ok(revisions
        .iter()
        .flat_map(|ics| model::ics::events(ics))
        .filter(|event| !event.cancelled && !mirror(&event.uid))
        .collect())
}

/// Provider readback for one assigned Person, without persisting their
/// delivery address or event details in DBOS.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ParticipantSync {
    pub person_id: Uuid,
    pub access: String,
}

/// Reconcile direct reader grants after provisioning. The
/// caller holds the same project write lane as setup and the Deadline mirror.
///
/// # Errors
/// Returns an error if the owning Firm, calendar, membership authority, or
/// provider readback cannot be verified.
pub async fn sync_membership(
    application_store: &ApplicationStore,
    project_id: Uuid,
    calendar: &dyn CalendarService,
) -> Result<Vec<ParticipantSync>, ProjectCalendarError> {
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(sync_db)?;
    let project = find(application_store, project_id).await?;
    let firm_id = project
        .firm_id
        .ok_or_else(|| ProjectCalendarError::Db("Project Firm is missing".into()))?;
    let Some(owner) = crate::firms::calendar_owner(firm_id)
        .await
        .map_err(sync_db)?
    else {
        return Ok(Vec::new());
    };
    let calendar_id = match configured(&project) {
        Some(id) => id,
        None if project.status == "open" => {
            ensure(application_store, project_id, calendar).await?;
            configured(&find(application_store, project_id).await?)
                .ok_or_else(|| ProjectCalendarError::Db("Project calendar is missing".into()))?
        }
        None => return Ok(Vec::new()),
    };

    // A recorded id is an operator input. Verify it still identifies this
    // Project's calendar in the owning Firm's Workspace before sharing.
    verify_private_calendar(calendar, &project.code, &calendar_id).await?;
    let assigned = if project.status == "open" {
        load_rosters(&db, &[project.id])
            .await?
            .remove(&project.id)
            .unwrap_or_default()
            .into_iter()
            .map(|row| row.0)
            .collect::<BTreeSet<_>>()
    } else {
        BTreeSet::new()
    };
    let (desired, mut report) = if project.status == "open" {
        let mut rosters = load_rosters(&db, &[project.id]).await?;
        eligible_roster(
            rosters.remove(&project.id).unwrap_or_default(),
            &owner,
            firm_approved_email_domain(&db, firm_id).await?.as_deref(),
            CalendarPurpose::Access,
        )?
    } else {
        Default::default()
    };

    reconcile_reader_grants(
        &db,
        calendar,
        project_id,
        firm_id,
        &calendar_id,
        &desired,
        &mut report,
    )
    .await?;

    let open_project_code = (project.status == "open").then_some(project.code.as_str());
    let policy = invitation_policy(&db, &project).await?;
    calendar
        .reconcile_project_events(
            &calendar_id,
            open_project_code,
            &desired,
            &assigned,
            &policy,
        )
        .await?;
    Ok(report)
}

async fn reconcile_reader_grants(
    db: &crate::postgres::PostgresDb,
    calendar: &dyn CalendarService,
    project_id: Uuid,
    firm_id: Uuid,
    calendar_id: &str,
    desired: &BTreeMap<Uuid, String>,
    report: &mut [ParticipantSync],
) -> Result<(), ProjectCalendarError> {
    let managed: BTreeSet<String> = sqlx::query_scalar("SELECT email FROM project_calendar_grant WHERE project_id = $1 AND firm_id = $2 AND calendar_id = $3")
    .bind(project_id)
    .bind(firm_id)
    .bind(calendar_id)
    .fetch_all(db.pool())
    .await
    .map_err(sync_db)?
    .into_iter()
    .collect();

    // Revoke expired job grants before attempting new grants. Direct
    // grants that predate this job never enter the ledger.
    for email in managed
        .iter()
        .filter(|email| !desired.values().any(|value| value == *email))
    {
        calendar.revoke_reader(calendar_id, email).await?;
        delete_grant(db, project_id, firm_id, calendar_id, email).await?;
    }
    for (person_id, email) in desired {
        calendar
            .verify_workspace_member(email)
            .await
            .map_err(|source| ProjectCalendarError::Participant {
                person_id: *person_id,
                source,
            })?;
    }

    let current: BTreeMap<_, _> = calendar
        .members(calendar_id)
        .await?
        .into_iter()
        .map(|member| (member.email.to_ascii_lowercase(), member.role))
        .collect();
    for row in report {
        let Some(email) = desired.get(&row.person_id) else {
            continue;
        };
        ensure_direct_reader_grant(
            db,
            calendar,
            project_id,
            firm_id,
            calendar_id,
            email,
            current.contains_key(email),
        )
        .await?;
        let error_for = |source| ProjectCalendarError::Participant {
            person_id: row.person_id,
            source,
        };
        if !calendar
            .ensure_reader_calendar(calendar_id, email)
            .await
            .map_err(error_for)?
        {
            return Err(error_for(CalendarError::Api {
                action: "verifying assigned participant access",
                status: 403,
            }));
        }
        row.access = "verified".into();
    }

    Ok(())
}

async fn ensure_direct_reader_grant(
    db: &crate::postgres::PostgresDb,
    calendar: &dyn CalendarService,
    project_id: Uuid,
    firm_id: Uuid,
    calendar_id: &str,
    email: &str,
    already_shared: bool,
) -> Result<(), ProjectCalendarError> {
    if already_shared {
        return Ok(());
    }
    // Record intent before calling the provider. A retry reads the ACL first.
    let inserted = sqlx::query(
        "INSERT INTO project_calendar_grant (project_id, firm_id, calendar_id, email)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(project_id)
    .bind(firm_id)
    .bind(calendar_id)
    .bind(email)
    .execute(db.pool())
    .await
    .map_err(sync_db)?
    .rows_affected()
        != 0;
    if !calendar.grant_reader(calendar_id, email).await? && inserted {
        delete_grant(db, project_id, firm_id, calendar_id, email).await?;
    }
    Ok(())
}

/// Person, participation, Lawyer DRI, role, email, confirmed, Firm membership, and whether the person keeps this
/// simulated-matters deployment's demo matters off their own calendar.
type RosterRow = (
    Uuid,
    String,
    bool,
    String,
    String,
    bool,
    Option<String>,
    bool,
);
type Roster = (BTreeMap<Uuid, String>, Vec<ParticipantSync>);

/// Eligible guests, assigned Person ids, and the gap for each ineligible assignee.
#[derive(Debug, Clone, Default)]
pub(crate) struct GuestRoster {
    pub eligible: BTreeMap<Uuid, String>,
    pub assigned: BTreeSet<Uuid>,
    pub gaps: BTreeMap<Uuid, String>,
}

/// The scoped roster for direct reader grants also receives Deadline invitations.
pub(crate) async fn deadline_guests(
    project: &Project,
    calendar_id: &str,
    calendar: &dyn CalendarService,
) -> Result<GuestRoster, ProjectCalendarError> {
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(sync_db)?;
    let roster = invitation_guest_roster(&db, project).await?;
    verify_private_calendar(calendar, &project.code, calendar_id).await?;
    for (&person_id, email) in &roster.eligible {
        calendar
            .verify_workspace_member(email)
            .await
            .map_err(|source| ProjectCalendarError::Participant { person_id, source })?;
    }
    Ok(roster)
}

async fn load_rosters(
    db: &crate::postgres::PostgresDb,
    projects: &[Uuid],
) -> Result<BTreeMap<Uuid, Vec<RosterRow>>, ProjectCalendarError> {
    let rows = sqlx::query_as::<_, (Uuid, Uuid, String, bool, String, String, bool, Option<String>, bool)>(
        "SELECT r.project_id, p.id, r.participation, r.is_lawyer_dri, p.role, p.email, p.email_confirmed, f.membership,
                p.simulated_matters_hidden AND $3
         FROM person_project_role r JOIN person p ON p.id = r.person_id
         JOIN project pr ON pr.id = r.project_id
         LEFT JOIN person_firm_role f ON f.person_id = p.id AND f.firm_id = pr.firm_id
         WHERE r.project_id = ANY($1) AND NOT r.is_client_dri AND r.participation <> ALL($2::text[])
         ORDER BY r.inserted_at, r.id",
    )
    .bind(projects)
    .bind(projects::PARTICIPATION_CLIENT_SIDE)
    .bind(crate::config::simulated_matters())
    .fetch_all(db.pool())
    .await
    .map_err(sync_db)?;
    let mut rosters = BTreeMap::<_, Vec<_>>::new();
    for (project, person, participation, dri, role, email, confirmed, membership, hidden) in rows {
        rosters.entry(project).or_default().push((
            person,
            participation,
            dri,
            role,
            email,
            confirmed,
            membership,
            hidden,
        ));
    }
    Ok(rosters)
}

/// A recorded Project Calendar and the participants eligible for a free/busy check.
pub struct SharedCalendar {
    pub project_id: Uuid,
    pub code: String,
    pub calendar_id: Option<String>,
    pub people: Vec<Uuid>,
}

/// Shared calendars to query as each participant, limited to the caller's authorized Firms.
/// The provider checks the participant's access on every free/busy read.
pub async fn shared_freebusy_calendars(
    db: &crate::postgres::PostgresDb,
    firms: &[Uuid],
    people: &[Uuid],
) -> Result<BTreeMap<Uuid, Vec<SharedCalendar>>, ProjectCalendarError> {
    calendar_candidates(db, firms, people, CalendarPurpose::Access).await
}

/// Existing assigned Project Calendars for projecting private busy holds.
pub async fn booking_calendars(
    db: &crate::postgres::PostgresDb,
    firms: &[Uuid],
    person: Uuid,
) -> Result<BTreeMap<Uuid, Vec<SharedCalendar>>, ProjectCalendarError> {
    calendar_candidates(db, firms, &[person], CalendarPurpose::Booking).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CalendarPurpose {
    Access,
    Booking,
}

type CalendarCandidateRow = (Uuid, Uuid, String, Option<String>, String, Option<String>);

async fn calendar_candidates(
    db: &crate::postgres::PostgresDb,
    firms: &[Uuid],
    people: &[Uuid],
    purpose: CalendarPurpose,
) -> Result<BTreeMap<Uuid, Vec<SharedCalendar>>, ProjectCalendarError> {
    let projects: Vec<CalendarCandidateRow> = crate::firms::calendar_owners_query()
        .push("SELECT p.id, p.firm_id, p.code, p.calendar_id, c.owner, f.approved_email_domain
               FROM project p JOIN calendar_owners c ON c.firm_id = p.firm_id
               JOIN firm f ON f.id = p.firm_id
               WHERE c.owner IS NOT NULL AND p.status = 'open' AND p.firm_id = ANY(")
        .push_bind(firms)
        .push(") AND EXISTS (SELECT 1 FROM person_project_role r WHERE r.project_id = p.id AND r.person_id = ANY(")
        .push_bind(people)
        .push("))")
        .build_query_as()
        .fetch_all(db.pool())
        .await
        .map_err(sync_db)?;
    let ids: Vec<_> = projects.iter().map(|(id, ..)| *id).collect();
    let mut rosters = load_rosters(db, &ids).await?;
    let mut calendars = BTreeMap::<_, Vec<_>>::new();
    for (id, firm, code, calendar_id, owner, approved) in projects {
        if purpose == CalendarPurpose::Booking
            && calendar_id.as_deref().is_none_or(|id| id.trim().is_empty())
        {
            continue;
        }
        let (eligible, _) = eligible_roster(
            rosters.remove(&id).unwrap_or_default(),
            &owner,
            approved.as_deref(),
            purpose,
        )?;
        let people: Vec<_> = eligible
            .into_keys()
            .filter(|person| people.contains(person))
            .collect();
        if !people.is_empty() {
            calendars.entry(firm).or_default().push(SharedCalendar {
                project_id: id,
                code,
                calendar_id,
                people,
            });
        }
    }
    Ok(calendars)
}

fn eligible_roster(
    rows: Vec<RosterRow>,
    owner: &str,
    approved_domain: Option<&str>,
    purpose: CalendarPurpose,
) -> Result<Roster, ProjectCalendarError> {
    let owner_domain = owner.rsplit_once('@').map(|(_, domain)| domain);
    let mut desired = BTreeMap::new();
    let mut report = Vec::new();
    let mut has_lawyer_dri = false;
    let mut clerks = Vec::new();
    for (person_id, participation, is_lawyer_dri, role, email, confirmed, membership, hidden) in
        rows
    {
        let role = Role::parse(&role).ok_or_else(|| sync_db("unknown persisted Person role"))?;
        let expected = match role {
            Role::Clerk => crate::firms::FirmMembership::Clerk,
            Role::Lawyer => crate::firms::FirmMembership::Lawyer,
            Role::Owner | Role::Admin => crate::firms::FirmMembership::Admin,
            Role::Client => continue,
        };
        let address = email.trim().to_ascii_lowercase();
        // A promotion can leave an existing lawyer assignment on the same side
        // of the Project. Use it only for generating private Busy holds.
        let booking_promotion = purpose == CalendarPurpose::Booking
            && participation == "lawyer"
            && matches!(role, Role::Admin | Role::Owner);
        let gap = if hidden {
            Some("simulated_matters_hidden")
        } else if participation != projects::participation_for_role(role) && !booking_promotion {
            Some("project_role_mismatch")
        } else if membership.as_deref() != Some(expected.as_str()) {
            Some("not_a_firm_member")
        } else {
            delivery_gap(&address, confirmed, owner_domain, approved_domain)
        };
        report.push(ParticipantSync {
            person_id,
            access: gap.unwrap_or("pending").into(),
        });
        if gap.is_none() {
            if role == Role::Clerk {
                clerks.push(person_id);
            } else {
                has_lawyer_dri |= is_lawyer_dri;
            }
            desired.insert(person_id, address);
        }
    }

    if !has_lawyer_dri {
        for clerk in clerks {
            desired.remove(&clerk);
            if let Some(row) = report.iter_mut().find(|row| row.person_id == clerk) {
                row.access = "no_supervising_lawyer".into();
            }
        }
    }

    Ok((desired, report))
}

fn delivery_gap(
    address: &str,
    confirmed: bool,
    owner_domain: Option<&str>,
    approved_domain: Option<&str>,
) -> Option<&'static str> {
    let Some((local, domain)) = address.rsplit_once('@') else {
        return Some("missing_or_placeholder_address");
    };
    if local.is_empty()
        || local.contains('@')
        || address.chars().any(char::is_whitespace)
        || domain.ends_with(".invalid")
        || domain == "example.com"
    {
        Some("missing_or_placeholder_address")
    } else if !confirmed {
        Some("unverified_address")
    } else if !domain_is_firm_workspace(domain, owner_domain, approved_domain) {
        Some("outside_firm_workspace")
    } else {
        None
    }
}

fn domain_is_firm_workspace(
    domain: &str,
    owner_domain: Option<&str>,
    approved_domain: Option<&str>,
) -> bool {
    owner_domain.is_some_and(|owner| domain.eq_ignore_ascii_case(owner))
        || approved_domain.is_some_and(|approved| domain.eq_ignore_ascii_case(approved))
}

pub(crate) async fn firm_approved_email_domain(
    db: &crate::postgres::PostgresDb,
    firm_id: Uuid,
) -> Result<Option<String>, ProjectCalendarError> {
    sqlx::query_scalar("SELECT approved_email_domain FROM firm WHERE id = $1")
        .bind(firm_id)
        .fetch_optional(db.pool())
        .await
        .map_err(sync_db)
        .map(Option::flatten)
}

async fn delete_grant(
    db: &crate::postgres::PostgresDb,
    project_id: Uuid,
    firm_id: Uuid,
    calendar_id: &str,
    email: &str,
) -> Result<(), ProjectCalendarError> {
    sqlx::query("DELETE FROM project_calendar_grant WHERE project_id = $1 AND firm_id = $2 AND calendar_id = $3 AND email = $4")
    .bind(project_id)
    .bind(firm_id)
    .bind(calendar_id)
    .bind(email)
    .execute(db.pool())
    .await
    .map_err(sync_db)?;
    Ok(())
}

fn sync_db(error: impl std::fmt::Display) -> ProjectCalendarError {
    ProjectCalendarError::Db(error.to_string())
}

/// Make the Project's calendar read-only and clear its booking link. Every
/// writer becomes a reader; the owner is untouched. The calendar and its
/// events are kept: they are part of the matter's record.
///
/// A Project with no recorded calendar, or whose calendar is gone, still has
/// its booking link cleared.
///
/// # Errors
/// A store or provider failure.
pub async fn close(
    application_store: &ApplicationStore,
    project_id: Uuid,
    calendar: &dyn CalendarService,
) -> Result<CalendarReport, ProjectCalendarError> {
    let project = find(application_store, project_id).await?;
    if project.booking_url.is_some() {
        projects::clear_booking_url(application_store, project_id).await?;
    }
    let Some(calendar_id) = configured(&project) else {
        return Ok(CalendarReport {
            outcome: CalendarOutcome::ReadOnly,
            calendar_id: None,
            changed: 0,
        });
    };
    if !calendar
        .recorded_calendar_matches(&project.code, &calendar_id)
        .await?
    {
        return Ok(CalendarReport {
            outcome: CalendarOutcome::RecordedResourceMissing,
            calendar_id: Some(calendar_id),
            changed: 0,
        });
    }
    let mut changed = 0;
    for member in calendar.members(&calendar_id).await? {
        if member.role == CalendarRole::Writer {
            calendar
                .set_member_role(&calendar_id, &member.email, CalendarRole::Reader)
                .await?;
            changed += 1;
        }
    }
    Ok(CalendarReport {
        outcome: CalendarOutcome::ReadOnly,
        calendar_id: Some(calendar_id),
        changed,
    })
}

async fn find(
    application_store: &ApplicationStore,
    project_id: Uuid,
) -> Result<Project, ProjectCalendarError> {
    projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| ProjectCalendarError::Db(error.to_string()))?
        .ok_or(ProjectCalendarError::NotFound)
}

fn configured(project: &Project) -> Option<String> {
    project
        .calendar_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use cloud::calendar::{CalendarRole, CalendarService, FakeCalendar, FAKE_CALENDAR_OWNER};

    use super::{close, ensure, CalendarOutcome};
    use crate::persons::{self, NewPerson, Role};
    use crate::projects::{self, UpdateProjectCommand};
    use crate::test_support::seed_calendar_project;

    #[test]
    fn calendar_outcomes_report_distinct_snake_case_slugs() {
        let outcomes = [
            CalendarOutcome::Created,
            CalendarOutcome::Adopted,
            CalendarOutcome::Present,
            CalendarOutcome::ReadOnly,
            CalendarOutcome::RecordedResourceMissing,
        ];
        let slugs: std::collections::BTreeSet<_> = outcomes.iter().map(|o| o.slug()).collect();
        assert_eq!(slugs.len(), outcomes.len());
        assert!(slugs
            .iter()
            .all(|slug| slug.chars().all(|c| c.is_ascii_lowercase() || c == '_')));
        assert_eq!(CalendarOutcome::ReadOnly.slug(), "read_only");
    }

    /// The provider already holds the access, so this Project's ledger does not claim to have granted it.
    #[tokio::test]
    async fn access_the_provider_already_gave_leaves_no_ledger_row() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (project, firm) = seed_calendar_project().await;
            crate::firms::set_calendar_owner(&db, Role::Owner, None, firm, FAKE_CALENDAR_OWNER)
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            ensure(&db, project, &calendar).await.unwrap();
            let id = calendar.calendars().pop().unwrap().id;
            let ledger = async |email: &str| {
                super::ensure_direct_reader_grant(&pg, &calendar, project, firm, &id, email, false)
                    .await
                    .unwrap();
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM project_calendar_grant WHERE email=$1",
                )
                .bind(email)
                .fetch_one(pg.pool())
                .await
                .unwrap()
            };
            assert_eq!(ledger("new@firm.test").await, 1);
            calendar.grant_reader(&id, "held@firm.test").await.unwrap();
            assert_eq!(ledger("held@firm.test").await, 0);
        })
        .await;
    }

    #[test]
    fn a_person_hiding_demo_matters_gets_no_calendar_access_or_invitation() {
        let row = |hidden: bool| {
            (
                uuid::Uuid::new_v4(),
                "lawyer".to_owned(),
                true,
                "lawyer".to_owned(),
                "lawyer@firm.test".to_owned(),
                true,
                Some("lawyer".to_owned()),
                hidden,
            )
        };
        let shown = row(false);
        let hidden = row(true);
        let mut unread = shown.clone();
        unread.3 = "unrecorded".into();
        let refused = super::eligible_roster(
            vec![unread],
            "owner@firm.test",
            None,
            super::CalendarPurpose::Access,
        );
        assert!(refused
            .map(drop)
            .unwrap_err()
            .to_string()
            .contains("unknown persisted Person role"));
        let (desired, report) = super::eligible_roster(
            vec![shown.clone(), hidden.clone()],
            "owner@firm.test",
            None,
            super::CalendarPurpose::Access,
        )
        .unwrap();
        assert!(desired.contains_key(&shown.0));
        assert!(!desired.contains_key(&hidden.0));
        let gap = report.iter().find(|row| row.person_id == hidden.0).unwrap();
        assert_eq!(gap.access, "simulated_matters_hidden");
    }

    #[tokio::test]
    async fn replay_keeps_each_calendar_event_revision_once() {
        use super::backup_events;
        use crate::project_surfaces::{activity_receipts, ActivityScope};
        use cloud::calendar::CalendarEventBackup;

        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, firm) = seed_calendar_project().await;
            crate::firms::set_calendar_owner(&db, Role::Owner, None, firm, FAKE_CALENDAR_OWNER).await.unwrap();
            let calendar = FakeCalendar::default();
            ensure(&db, project, &calendar).await.unwrap();
            let id = calendar.calendars().pop().unwrap().id;
            for etag in ["one", "two"] {
                calendar.set_event_backups(&id, vec![CalendarEventBackup {
                    href: "/event.ics".into(), etag: etag.into(),
                    ics: format!("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:{etag}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"),
                }]);
                assert_eq!(backup_events(&db, project, &calendar).await.unwrap(), 1);
                assert_eq!(backup_events(&db, project, &calendar).await.unwrap(), 0);
            }
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let saved = sqlx::query_scalar::<_, String>("SELECT ics FROM project_calendar_event_backup WHERE project_id=$1 ORDER BY etag")
                .bind(project).fetch_all(pg.pool()).await.unwrap();
            crate::docusign_completion::checkpoint(&pg,firm,uuid::Uuid::new_v4(),chrono::Utc::now()).await.unwrap();
            for scope in [ActivityScope::Projects(&[project]), ActivityScope::Firm(firm)] {
                let firm_scope = matches!(scope, ActivityScope::Firm(_));
                let receipts = activity_receipts(&pg, scope).await.unwrap();
                assert_eq!(receipts.iter().any(|(source, _)| source == "DocuSign completion sync"),firm_scope);
                assert!(receipts.iter().any(|(source, _)| source == "Project Calendar backup"));
            }
            for scope in [ActivityScope::Projects(&[]), ActivityScope::Firm(uuid::Uuid::new_v4())] {
                assert!(activity_receipts(&pg, scope).await.unwrap().is_empty());
            }
            assert_eq!(saved.len(), 2);
            assert!(saved[0].contains("SUMMARY:one\r\n"));
            assert!(saved[1].contains("SUMMARY:two\r\n"));
        }).await;
    }

    #[tokio::test]
    async fn the_timeline_reads_each_events_latest_revision_without_mirrors_or_cancellations() {
        crate::test_support::with_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (project, firm) = seed_calendar_project().await;
            let event = |uid: &str, summary: &str, extra: &str| {
                format!("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{summary}\r\nDTSTART:20261212T170000Z\r\n{extra}END:VEVENT\r\nEND:VCALENDAR\r\n")
            };
            let rows = [
                ("/a.ics", "1", event("a@example.test", "Mediation", ""), "2026-12-01T00:00:00Z"),
                ("/a.ics", "2", event("a@example.test", "Mediation moved", ""), "2026-12-02T00:00:00Z"),
                ("/m.ics", "1", event("mirror@example.test", "Deadline mirror", ""), "2026-12-01T00:00:00Z"),
                ("/c.ics", "1", event("c@example.test", "Called off", "STATUS:CANCELLED\r\n"), "2026-12-01T00:00:00Z"),
            ];
            for (href, etag, ics, at) in rows {
                sqlx::query(
                    "INSERT INTO project_calendar_event_backup (project_id,firm_id,calendar_id,resource_href,etag,ics,backed_up_at) \
                     VALUES ($1,$2,'cal',$3,$4,$5,$6::timestamptz)",
                )
                .bind(project).bind(firm).bind(href).bind(etag).bind(ics).bind(at)
                .execute(pg.pool()).await.unwrap();
            }
            sqlx::query(
                "INSERT INTO project_calendar_event_link (project_id,calendar_id,event_id,item_kind,item_id) \
                 VALUES ($1,'cal','mirror','deadline',$2)",
            )
            .bind(project).bind(uuid::Uuid::new_v4())
            .execute(pg.pool()).await.unwrap();
            let events = super::recorded_events(&pg, project).await.unwrap();
            let titles: Vec<_> = events.iter().map(|event| event.summary.as_str()).collect();
            assert_eq!(titles, ["Mediation moved"]);
        }).await;
    }

    #[tokio::test]
    async fn a_closed_calendar_waits_for_an_archive_covering_its_latest_events() {
        use cloud::calendar::CalendarEventBackup;
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (project, firm) = seed_calendar_project().await;
            crate::firms::set_calendar_owner(&db, Role::Owner, None, firm, FAKE_CALENDAR_OWNER).await.unwrap();
            let calendar = FakeCalendar::default();
            ensure(&db, project, &calendar).await.unwrap();
            let id = calendar.calendars().pop().unwrap().id;
            sqlx::query("UPDATE project SET status='closed' WHERE id=$1").bind(project).execute(pg.pool()).await.unwrap();

            let snapshot = || sqlx::query_scalar::<_, String>("SELECT pg_current_snapshot()::text").fetch_one(pg.pool());
            let too_early = snapshot().await.unwrap();
            super::backup_events(&db, project, &calendar).await.unwrap();
            super::confirm_archived_calendars(&pg, &too_early, uuid::Uuid::now_v7()).await.unwrap();
            super::backup_events(&db, project, &calendar).await.unwrap();
            assert!(calendar.calendar_exists(&id).await.unwrap());

            super::confirm_archived_calendars(&pg, &snapshot().await.unwrap(), uuid::Uuid::now_v7()).await.unwrap();
            calendar.set_event_backups(&id, vec![CalendarEventBackup {
                href: "/late.ics".into(), etag: "late".into(), ics: "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:late\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n".into(),
            }]);
            super::backup_events(&db, project, &calendar).await.unwrap();
            assert!(calendar.calendar_exists(&id).await.unwrap());
            super::confirm_archived_calendars(&pg, &snapshot().await.unwrap(), uuid::Uuid::now_v7()).await.unwrap();
            sqlx::query("UPDATE project SET status='open' WHERE id=$1").bind(project).execute(pg.pool()).await.unwrap();
            super::backup_events(&db, project, &calendar).await.unwrap();
            assert!(calendar.calendar_exists(&id).await.unwrap());
            sqlx::query("UPDATE project SET status='closed' WHERE id=$1").bind(project).execute(pg.pool()).await.unwrap();
            super::backup_events(&db, project, &calendar).await.unwrap();
            assert!(!calendar.calendar_exists(&id).await.unwrap());
            assert!(projects::find_by_id(&db, project).await.unwrap().unwrap().calendar_id.is_none());
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM project_calendar_event_backup WHERE project_id=$1")
                .bind(project).fetch_one(pg.pool()).await.unwrap();
            assert_eq!(count, 1);
        }).await;
    }

    #[tokio::test]
    async fn membership_candidates_follow_the_firm_calendar_owner() {
        use crate::firms::set_calendar_owner;

        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, firm) = seed_calendar_project().await;
            set_calendar_owner(&db, Role::Owner, None, firm, FAKE_CALENDAR_OWNER)
                .await
                .unwrap();
            assert_eq!(super::membership_candidates().await.unwrap(), [project]);
            let calendar = FakeCalendar::default();
            for _ in 0..2 {
                super::sync_membership(&db, project, &calendar)
                    .await
                    .unwrap();
            }
            assert_eq!(calendar.created(), 1);
            let saved = projects::find_by_id(&db, project).await.unwrap().unwrap();
            assert_eq!(
                saved.calendar_id.as_deref(),
                Some(calendar.calendars()[0].id.as_str())
            );
            assert_eq!(super::membership_candidates().await.unwrap(), [project]);

            set_calendar_owner(&db, Role::Owner, None, firm, "")
                .await
                .unwrap();
            assert!(super::membership_candidates().await.unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_recorded_calendar_for_another_project_is_never_used_for_cleanup() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, _) = seed_calendar_project().await;
            let calendar = FakeCalendar::default();
            let other = calendar
                .create_calendar("other-project", "UTC")
                .await
                .unwrap();
            let writer = "writer@calendar.test";
            calendar
                .set_member_role(&other.id, writer, CalendarRole::Writer)
                .await
                .unwrap();
            projects::set_calendar_id(&db, project, &other.id)
                .await
                .unwrap();

            assert_eq!(
                ensure(&db, project, &calendar).await.unwrap().outcome,
                CalendarOutcome::RecordedResourceMissing
            );
            let preview = crate::deadline_calendar::reconcile(&db, &calendar, project, None, true)
                .await
                .unwrap();
            assert_eq!(
                preview.outcome,
                crate::deadline_calendar::MirrorOutcome::RecordedResourceMissing
            );
            assert_eq!(
                close(&db, project, &calendar).await.unwrap().outcome,
                CalendarOutcome::RecordedResourceMissing
            );
            assert_eq!(
                calendar.sharing(&other.id).get(writer),
                Some(&CalendarRole::Writer)
            );
            assert_eq!(calendar.created(), 1);
        })
        .await;
    }

    async fn move_membership_to_another_firm(person_id: uuid::Uuid, firm_id: uuid::Uuid) {
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        sqlx::query(
            "WITH other AS (
                 INSERT INTO firm (name, slug, status)
                 VALUES ('Other Calendar Firm', 'other-calendar-firm', 'active') RETURNING id)
             UPDATE person_firm_role SET firm_id = other.id FROM other
             WHERE person_id = $1 AND firm_id = $2",
        )
        .bind(person_id)
        .bind(firm_id)
        .execute(pg.pool())
        .await
        .unwrap();
    }

    async fn assert_no_shared_calendars(
        db: &crate::postgres::PostgresDb,
        firms: &[uuid::Uuid],
        person: uuid::Uuid,
    ) {
        assert!(super::shared_freebusy_calendars(db, firms, &[person])
            .await
            .unwrap()
            .is_empty());
    }

    async fn assert_booking_for_promoted_lawyer(
        db: &crate::application_store::ApplicationStore,
        pg: &crate::postgres::PostgresDb,
        firm_id: uuid::Uuid,
        assignment: &projects::PersonProjectRole,
        calendar_id: &str,
    ) {
        sqlx::query("UPDATE person_project_role SET participation = 'lawyer' WHERE id = $1")
            .bind(assignment.id)
            .execute(pg.pool())
            .await
            .unwrap();
        let person_id = assignment.person_id;
        assert_no_shared_calendars(pg, &[firm_id], person_id).await;
        let booking = super::booking_calendars(pg, &[firm_id], person_id)
            .await
            .unwrap();
        assert_eq!(
            booking[&firm_id][0].calendar_id.as_deref(),
            Some(calendar_id)
        );
        assert!(super::booking_calendars(pg, &[], person_id)
            .await
            .unwrap()
            .is_empty());
        sqlx::query("UPDATE project SET calendar_id = NULL WHERE id = $1")
            .bind(assignment.project_id)
            .execute(pg.pool())
            .await
            .unwrap();
        assert!(super::booking_calendars(pg, &[firm_id], person_id)
            .await
            .unwrap()
            .is_empty());
        projects::set_calendar_id(db, assignment.project_id, calendar_id)
            .await
            .unwrap();
    }

    async fn create_calendar_participant(
        db: &crate::application_store::ApplicationStore,
        firm_id: uuid::Uuid,
        name: &str,
        email: &str,
        role: Role,
        membership: crate::firms::FirmMembership,
    ) -> persons::Person {
        use crate::firms::{self, NewPersonFirmRole};

        let person = persons::create(db, &NewPerson::with_role(name, email, role))
            .await
            .unwrap();
        persons::set_email_confirmed(db, person.id, true)
            .await
            .unwrap();
        firms::add_membership(
            db,
            &NewPersonFirmRole {
                person_id: person.id,
                firm_id,
                membership,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        person
    }

    #[tokio::test]
    async fn assignments_share_calendar_access_and_freebusy_for_the_same_roster() {
        use crate::firms::{self, FirmMembership};
        use crate::participation::{
            add_participant, remove_participant, AddParticipantCommand, DriActor, DriRequest,
        };

        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project_id, firm_id) = seed_calendar_project().await;
            firms::set_calendar_owner(&db, Role::Owner, None, firm_id, FAKE_CALENDAR_OWNER)
                .await
                .unwrap();
            let calendar = FakeCalendar::default();
            ensure(&db, project_id, &calendar).await.unwrap();
            let calendar_id = calendar.calendars().pop().unwrap().id;
            for (name, role, membership) in [
                ("supervisor", Role::Lawyer, FirmMembership::Lawyer),
                ("clerk", Role::Clerk, FirmMembership::Clerk),
                ("lawyer", Role::Lawyer, FirmMembership::Lawyer),
                ("admin", Role::Admin, FirmMembership::Admin),
                ("owner", Role::Owner, FirmMembership::Admin),
            ] {
                let dri = if name == "supervisor" {
                    DriRequest::Designate(projects::DriSide::Lawyer)
                } else {
                    DriRequest::Unchanged
                };
                let email = format!("participant-{name}@calendar.test");
                let person =
                    create_calendar_participant(&db, firm_id, name, &email, role, membership).await;
                let row = add_participant(
                    &db,
                    &AddParticipantCommand {
                        project_id,
                        person_id: person.id,
                        dri,
                        actor: DriActor::System,
                    },
                )
                .await
                .unwrap();
                if name == "supervisor" {
                    assert_participant_calendar_repair(
                        firm_id,
                        person.id,
                        &calendar,
                        &calendar_id,
                        &email,
                    )
                    .await;
                }
                super::sync_membership(&db, project_id, &calendar)
                    .await
                    .unwrap();
                assert_eq!(
                    calendar.sharing(&calendar_id).get(&email),
                    Some(&CalendarRole::Reader)
                );
                let pg = crate::postgres::PostgresDb::application().await.unwrap();
                let calendars = super::shared_freebusy_calendars(&pg, &[firm_id], &[person.id])
                    .await
                    .unwrap();
                assert!(calendars[&firm_id]
                    .iter()
                    .any(|shared| shared.calendar_id.as_ref() == Some(&calendar_id)
                        && shared.people.contains(&person.id)));
                assert_no_shared_calendars(&pg, &[], person.id).await;
                if role == Role::Owner {
                    assert_booking_for_promoted_lawyer(&db, &pg, firm_id, &row, &calendar_id).await;
                }
                if row.is_lawyer_dri {
                    continue;
                }
                if name == "lawyer" {
                    move_membership_to_another_firm(person.id, firm_id).await;
                    let report = super::sync_membership(&db, project_id, &calendar)
                        .await
                        .unwrap();
                    assert!(report
                        .iter()
                        .any(|r| r.person_id == person.id && r.access == "not_a_firm_member"));
                    assert_no_shared_calendars(&pg, &[firm_id], person.id).await;
                    assert!(!calendar.sharing(&calendar_id).contains_key(&email));
                }
                remove_participant(&db, project_id, row.id, DriActor::System)
                    .await
                    .unwrap();
                super::sync_membership(&db, project_id, &calendar)
                    .await
                    .unwrap();
                assert!(!calendar.sharing(&calendar_id).contains_key(&email));
                assert_no_shared_calendars(&pg, &[firm_id], person.id).await;
            }
        })
        .await;
    }

    async fn assert_participant_calendar_repair(
        firm_id: uuid::Uuid,
        person_id: uuid::Uuid,
        calendar: &FakeCalendar,
        calendar_id: &str,
        email: &str,
    ) {
        use super::{participant_calendar_access, participant_calendar_assignments};

        let mut assignments =
            participant_calendar_assignments(firm_id, person_id, Some("calendar-test"))
                .await
                .unwrap();
        assert_eq!(assignments.len(), 1);
        let audit = participant_calendar_access(
            firm_id,
            person_id,
            assignments.remove(0),
            Some(calendar),
            false,
        )
        .await
        .unwrap();
        let audit = serde_json::to_value(audit).unwrap();
        assert_eq!(audit["managed_grant"], false);
        assert_eq!(audit["provider_access"], "no_direct_acl");
        let assignment =
            participant_calendar_assignments(firm_id, person_id, Some("calendar-test"))
                .await
                .unwrap()
                .pop()
                .unwrap();
        let offline = participant_calendar_access(firm_id, person_id, assignment, None, false)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(offline).unwrap()["provider_access"],
            "provider_unavailable"
        );
        for _ in 0..2 {
            let assignment =
                participant_calendar_assignments(firm_id, person_id, Some("calendar-test"))
                    .await
                    .unwrap()
                    .pop()
                    .unwrap();
            let result =
                participant_calendar_access(firm_id, person_id, assignment, Some(calendar), true)
                    .await
                    .unwrap();
            assert!(result.verified());
            assert_eq!(
                calendar.sharing(calendar_id).get(email),
                Some(&CalendarRole::Reader)
            );
        }
    }

    async fn participant_access_json(
        firm_id: uuid::Uuid,
        person_id: uuid::Uuid,
        calendar: Option<&FakeCalendar>,
        apply: bool,
    ) -> serde_json::Value {
        use super::{participant_calendar_access, participant_calendar_assignments};

        let assignment = participant_calendar_assignments(firm_id, person_id, None)
            .await
            .unwrap()
            .pop()
            .unwrap();
        let calendar = calendar.map(|calendar| calendar as &dyn CalendarService);
        let access = participant_calendar_access(firm_id, person_id, assignment, calendar, apply)
            .await
            .unwrap();
        serde_json::to_value(access).unwrap()
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn participant_access_names_each_gap_before_it_trusts_the_provider() {
        use crate::firms::{self, FirmMembership};

        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project_id, firm_id) = seed_calendar_project().await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let calendar = FakeCalendar::default();
            let email = "gap-lawyer@calendar.test";
            let lawyer = create_calendar_participant(
                &db,
                firm_id,
                "lawyer",
                email,
                Role::Lawyer,
                FirmMembership::Lawyer,
            )
            .await;
            projects::add_participation(&db, project_id, lawyer.id, "lawyer")
                .await
                .unwrap();

            let unconfigured = participant_access_json(firm_id, lawyer.id, None, false).await;
            assert_eq!(unconfigured["eligibility"], "firm_calendar_unconfigured");
            assert_eq!(unconfigured["provider_access"], "not_checked");
            assert!(super::sync_membership(&db, project_id, &calendar)
                .await
                .unwrap()
                .is_empty());

            firms::set_calendar_owner(&db, Role::Owner, None, firm_id, FAKE_CALENDAR_OWNER)
                .await
                .unwrap();
            let unrecorded = participant_access_json(firm_id, lawyer.id, None, false).await;
            assert_eq!(unrecorded["eligibility"], "eligible");
            assert_eq!(unrecorded["provider_access"], "calendar_unrecorded");

            // A client-tier Person left on a firm-side assignment is never eligible.
            let client = persons::create(
                &db,
                &NewPerson::with_role("client", "gap-client@calendar.test", Role::Client),
            )
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO person_project_role (person_id, project_id, participation) VALUES ($1, $2, 'lawyer')",
            )
            .bind(client.id)
            .bind(project_id)
            .execute(pg.pool())
            .await
            .unwrap();
            let ineligible = participant_access_json(firm_id, client.id, None, false).await;
            assert_eq!(ineligible["eligibility"], "assignment_not_eligible");

            let clerk = create_calendar_participant(
                &db,
                firm_id,
                "clerk",
                "gap-clerk@calendar.test",
                Role::Clerk,
                FirmMembership::Clerk,
            )
            .await;
            projects::add_participation(&db, project_id, clerk.id, "clerk")
                .await
                .unwrap();
            let unsupervised = participant_access_json(firm_id, clerk.id, None, false).await;
            assert_eq!(unsupervised["eligibility"], "no_supervising_lawyer");

            ensure(&db, project_id, &calendar).await.unwrap();
            let calendar_id = calendar.calendars().pop().unwrap().id;
            projects::set_calendar_id(&db, project_id, "not-this-projects-calendar")
                .await
                .unwrap();
            let unverified =
                participant_access_json(firm_id, lawyer.id, Some(&calendar), false).await;
            assert_eq!(unverified["provider_access"], "calendar_unverified");
            projects::set_calendar_id(&db, project_id, &calendar_id)
                .await
                .unwrap();

            for (role, label) in [
                (CalendarRole::Writer, "writer"),
                (CalendarRole::Owner, "owner"),
                (CalendarRole::FreeBusyReader, "free_busy_reader"),
            ] {
                calendar
                    .set_member_role(&calendar_id, email, role)
                    .await
                    .unwrap();
                let present =
                    participant_access_json(firm_id, lawyer.id, Some(&calendar), false).await;
                assert_eq!(present["provider_role"], label);
                assert_eq!(present["provider_access"], "acl_present");
            }

            // Free/busy access is not read access, so an apply stays blocked.
            let blocked = participant_access_json(firm_id, lawyer.id, Some(&calendar), true).await;
            assert_eq!(blocked["provider_access"], "reader_unverified");
            assert_eq!(blocked["apply_outcome"], "blocked");
            let refused = super::sync_membership(&db, project_id, &calendar)
                .await
                .unwrap_err();
            assert!(
                matches!(refused, super::ProjectCalendarError::Participant { person_id, .. } if person_id == lawyer.id)
            );

            sqlx::query("UPDATE project SET status = 'closed', calendar_id = NULL WHERE id = $1")
                .bind(project_id)
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(super::sync_membership(&db, project_id, &calendar)
                .await
                .unwrap()
                .is_empty());
        })
        .await;
    }

    #[test]
    fn only_confirmed_addresses_inside_the_firm_workspace_are_eligible() {
        let firm = Some("firm.test");
        assert_eq!(
            super::delivery_gap("clerk@firm.test", true, firm, None),
            None
        );
        assert_eq!(
            super::delivery_gap("clerk@another-firm.test", true, firm, None),
            Some("outside_firm_workspace")
        );
        assert_eq!(
            super::delivery_gap("clerk@firm.test", false, firm, None),
            Some("unverified_address")
        );
        assert_eq!(
            super::delivery_gap("clerk@placeholder.invalid", true, firm, None),
            Some("missing_or_placeholder_address")
        );
        assert_eq!(
            super::delivery_gap("nobody", true, firm, None),
            Some("missing_or_placeholder_address")
        );
        assert_eq!(
            super::delivery_gap(
                "lawyer@firm-b.test",
                true,
                Some("firm-a.test"),
                Some("firm-b.test")
            ),
            None
        );
        assert_eq!(
            super::delivery_gap(
                "lawyer@firm-a.test",
                true,
                Some("firm-a.test"),
                Some("firm-b.test")
            ),
            None
        );
        assert_eq!(
            super::delivery_gap(
                "lawyer@other.test",
                true,
                Some("firm-a.test"),
                Some("firm-b.test")
            ),
            Some("outside_firm_workspace")
        );
    }

    #[tokio::test]
    async fn approved_firm_domain_is_eligible_for_calendar_guests() {
        use crate::firms::{self, FirmEdit, FirmMembership};
        use crate::participation::{add_participant, AddParticipantCommand, DriActor, DriRequest};

        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project_id, firm_id) = seed_calendar_project().await;
            firms::set_calendar_owner(&db, Role::Owner, None, firm_id, "calendar@firm-a.test")
                .await
                .unwrap();
            let lawyer = create_calendar_participant(
                &db,
                firm_id,
                "dri",
                "lawyer@firm-b.test",
                Role::Lawyer,
                FirmMembership::Lawyer,
            )
            .await;
            add_participant(
                &db,
                &AddParticipantCommand {
                    project_id,
                    person_id: lawyer.id,
                    dri: DriRequest::Designate(projects::DriSide::Lawyer),
                    actor: DriActor::System,
                },
            )
            .await
            .unwrap();
            let outsider = create_calendar_participant(
                &db,
                firm_id,
                "outsider",
                "lawyer@other.test",
                Role::Lawyer,
                FirmMembership::Lawyer,
            )
            .await;
            add_participant(
                &db,
                &AddParticipantCommand {
                    project_id,
                    person_id: outsider.id,
                    dri: DriRequest::Unchanged,
                    actor: DriActor::System,
                },
            )
            .await
            .unwrap();
            firms::update(
                &db,
                Role::Owner,
                None,
                firm_id,
                &FirmEdit {
                    approved_email_domain: Some("firm-b.test".into()),
                    ..FirmEdit::default()
                },
            )
            .await
            .unwrap();
            projects::set_calendar_id(&db, project_id, "calendar-id")
                .await
                .unwrap();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let row = super::find(&db, project_id).await.unwrap();
            let eligible = super::invitation_candidates(&pg, &row).await.unwrap();
            assert_eq!(
                eligible.get(&lawyer.id).map(String::as_str),
                Some("lawyer@firm-b.test")
            );
            assert!(!eligible.contains_key(&outsider.id));
            let gaps = super::invitation_gaps(&pg, &row).await.unwrap();
            assert_eq!(
                gaps.get(&outsider.id).map(String::as_str),
                Some("outside_firm_workspace")
            );
            super::set_guest_override(&pg, &row, "hearing", Some(&[lawyer.id]))
                .await
                .unwrap();
            let refused = super::set_guest_override(&pg, &row, "hearing", Some(&[outsider.id]))
                .await
                .unwrap_err();
            assert!(
                refused.to_string().contains("outside_firm_workspace"),
                "{refused}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn setup_creates_and_records_a_private_calendar() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, _) = seed_calendar_project().await;
            let calendar = FakeCalendar::default();
            for (email, role) in [
                ("lawyer@example.com", Role::Lawyer),
                ("clerk@example.com", Role::Clerk),
                ("client@example.com", Role::Client),
            ] {
                let person =
                    persons::create(&db, &NewPerson::with_role("Participant", email, role))
                        .await
                        .unwrap();
                projects::add_participation(
                    &db,
                    project,
                    person.id,
                    projects::participation_for_role(role),
                )
                .await
                .unwrap();
            }

            let report = ensure(&db, project, &calendar).await.unwrap();

            assert_eq!(report.outcome, CalendarOutcome::Created);
            assert_eq!(report.changed, 0);
            let created = calendar.calendars();
            assert_eq!(created.len(), 1);
            assert_eq!(created[0].summary, "calendar-test");
            let stored = projects::find_by_id(&db, project).await.unwrap().unwrap();
            assert_eq!(stored.calendar_id.as_deref(), Some(created[0].id.as_str()));
            let sharing = calendar.sharing(&created[0].id);
            for email in ["lawyer@example.com", "clerk@example.com"] {
                assert!(!sharing.contains_key(email));
            }
            assert_eq!(sharing.get(FAKE_CALENDAR_OWNER), Some(&CalendarRole::Owner));
            assert!(
                !sharing.contains_key("client@example.com"),
                "a client is never shared the calendar: {sharing:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn setup_is_idempotent() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, _) = seed_calendar_project().await;
            let calendar = FakeCalendar::default();

            ensure(&db, project, &calendar).await.unwrap();
            let again = ensure(&db, project, &calendar).await.unwrap();

            assert_eq!(again.outcome, CalendarOutcome::Present);
            assert_eq!(again.changed, 0, "nobody is re-shared");
            assert_eq!(calendar.created(), 1, "no second calendar");

            let id = calendar.calendars()[0].id.clone();
            calendar
                .set_member_role(&id, "lawyer@example.com", CalendarRole::Writer)
                .await
                .unwrap();
            calendar
                .set_member_role(&id, "manual@example.com", CalendarRole::Writer)
                .await
                .unwrap();

            let report = ensure(&db, project, &calendar).await.unwrap();

            assert_eq!(report.changed, 0);
            let sharing = calendar.sharing(&id);
            assert_eq!(
                sharing.get("lawyer@example.com"),
                Some(&CalendarRole::Writer)
            );
            assert_eq!(sharing.get(FAKE_CALENDAR_OWNER), Some(&CalendarRole::Owner));
            assert_eq!(
                sharing.get("manual@example.com"),
                Some(&CalendarRole::Writer)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_unrecorded_calendar_named_for_the_project_is_adopted() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, _) = seed_calendar_project().await;
            let calendar = FakeCalendar::default();
            projects::update_project(
                &db,
                project,
                &UpdateProjectCommand {
                    calendar_timezone: Some("America/Phoenix".into()),
                    ..UpdateProjectCommand::default()
                },
            )
            .await
            .unwrap();
            let preview = super::preview_ensure(&db, project, &calendar)
                .await
                .unwrap();
            assert_eq!(preview.outcome, CalendarOutcome::Created);
            assert_eq!(preview.calendar_id, None);
            assert_eq!(calendar.created(), 0);

            let existing = calendar
                .create_calendar("calendar-test", "UTC")
                .await
                .unwrap();

            let preview = super::preview_ensure(&db, project, &calendar)
                .await
                .unwrap();
            assert_eq!(preview.outcome, CalendarOutcome::Adopted);
            assert_eq!(preview.calendar_id.as_deref(), Some(existing.id.as_str()));
            assert_eq!(calendar.timezone(&existing.id).as_deref(), Some("UTC"));
            assert!(projects::find_by_id(&db, project)
                .await
                .unwrap()
                .unwrap()
                .calendar_id
                .is_none());

            let report = ensure(&db, project, &calendar).await.unwrap();

            assert_eq!(report.outcome, CalendarOutcome::Adopted);
            assert_eq!(report.calendar_id.as_deref(), Some(existing.id.as_str()));
            let present = ensure(&db, project, &calendar).await.unwrap();
            assert_eq!(present.outcome, CalendarOutcome::Present);
            assert_eq!(present.calendar_id, report.calendar_id);
            assert_eq!(calendar.created(), 1);
            assert_eq!(
                calendar.timezone(&existing.id).as_deref(),
                Some("America/Phoenix")
            );
            let stored = projects::find_by_id(&db, project).await.unwrap().unwrap();
            assert_eq!(stored.calendar_id.as_deref(), Some(existing.id.as_str()));
        })
        .await;
    }

    #[tokio::test]
    async fn a_deleted_recorded_calendar_is_reported_not_replaced() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, _) = seed_calendar_project().await;
            let calendar = FakeCalendar::default();
            ensure(&db, project, &calendar).await.unwrap();
            let id = calendar.calendars()[0].id.clone();
            calendar.delete(&id);

            let report = ensure(&db, project, &calendar).await.unwrap();

            assert_eq!(report.outcome, CalendarOutcome::RecordedResourceMissing);
            assert_eq!(calendar.created(), 1, "nothing is created in its place");
        })
        .await;
    }

    #[tokio::test]
    async fn close_makes_writers_readers_keeps_the_owner_and_clears_the_booking_link() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, _) = seed_calendar_project().await;
            let calendar = FakeCalendar::default();
            ensure(&db, project, &calendar).await.unwrap();
            let id = calendar.calendars()[0].id.clone();
            calendar
                .set_member_role(&id, "lawyer@example.com", CalendarRole::Writer)
                .await
                .unwrap();
            projects::update_project(
                &db,
                project,
                &UpdateProjectCommand {
                    booking_url: Some("https://calendar.app.google/synthetic".into()),
                    ..UpdateProjectCommand::default()
                },
            )
            .await
            .unwrap();

            let report = close(&db, project, &calendar).await.unwrap();

            assert_eq!(report.outcome, CalendarOutcome::ReadOnly);
            assert_eq!(report.changed, 1);
            let sharing = calendar.sharing(&id);
            assert_eq!(
                sharing.get("lawyer@example.com"),
                Some(&CalendarRole::Reader)
            );
            assert_eq!(sharing.get(FAKE_CALENDAR_OWNER), Some(&CalendarRole::Owner));
            let stored = projects::find_by_id(&db, project).await.unwrap().unwrap();
            assert_eq!(stored.booking_url, None);
            assert_eq!(stored.calendar_id.as_deref(), Some(id.as_str()));
        })
        .await;
    }

    #[tokio::test]
    async fn an_unrecorded_calendar_closes_and_backs_up_nothing_and_choices_are_checked() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (project, _) = seed_calendar_project().await;
            let calendar = FakeCalendar::default();

            let report = close(&db, project, &calendar).await.unwrap();
            assert_eq!(report.outcome, CalendarOutcome::ReadOnly);
            assert_eq!(report.calendar_id, None);
            assert_eq!(report.changed, 0);
            assert_eq!(
                super::backup_events(&db, project, &calendar).await.unwrap(),
                0
            );

            ensure(&db, project, &calendar).await.unwrap();
            let row = super::find(&db, project).await.unwrap();
            assert!(super::invitation_candidates(&pg, &row)
                .await
                .unwrap()
                .is_empty());
            assert!(
                super::set_guest_override(&pg, &row, "event-1", Some(&[uuid::Uuid::new_v4()]))
                    .await
                    .is_err()
            );
            assert_eq!(
                super::backup_events(&db, project, &calendar).await.unwrap(),
                0
            );

            sqlx::query("UPDATE project SET status = 'closed' WHERE id = $1")
                .bind(project)
                .execute(pg.pool())
                .await
                .unwrap();
            let preview = super::preview_ensure(&db, project, &calendar)
                .await
                .unwrap();
            assert_eq!(preview.outcome, CalendarOutcome::ReadOnly);
            assert_eq!(preview.calendar_id, row.calendar_id);

            let person = persons::create(
                &db,
                &NewPerson::new("Agent Placeholder", "hidden-demo@example.test"),
            )
            .await
            .unwrap()
            .id;
            super::set_simulated_matters_hidden(&pg, person, true)
                .await
                .unwrap();
            let hidden: bool =
                sqlx::query_scalar("SELECT simulated_matters_hidden FROM person WHERE id = $1")
                    .bind(person)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            assert!(hidden);
        })
        .await;
    }

    #[tokio::test]
    async fn setup_on_a_closed_matter_stays_read_only() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, _) = seed_calendar_project().await;
            let calendar = FakeCalendar::default();
            ensure(&db, project, &calendar).await.unwrap();
            // Closed directly: the lifecycle's close needs an offboarding letter.
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE project SET status = 'closed' WHERE id = $1")
                .bind(project)
                .execute(pg.pool())
                .await
                .unwrap();

            let report = ensure(&db, project, &calendar).await.unwrap();

            assert_eq!(report.outcome, CalendarOutcome::ReadOnly);
            let id = calendar.calendars()[0].id.clone();
            assert_eq!(
                calendar.sharing(&id),
                std::collections::BTreeMap::from([(
                    FAKE_CALENDAR_OWNER.into(),
                    CalendarRole::Owner
                )])
            );
        })
        .await;
    }

    fn backup(name: &str, etag: &str) -> cloud::calendar::CalendarEventBackup {
        cloud::calendar::CalendarEventBackup {
            href: format!("/{name}.ics"),
            etag: etag.into(),
            ics: format!(
                "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{name}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            ),
        }
    }

    #[tokio::test]
    async fn a_closing_calendar_survives_late_changes_and_an_interrupted_deletion() {
        use crate::deadline_calendar::fault_tests::Matter;
        crate::test_support::with_postgres(async {
            let matter = Matter::open().await;
            let (db, pg, calendar) = (&matter.db, &matter.pg, &matter.calendar);
            let firm: uuid::Uuid = sqlx::query_scalar("SELECT firm_id FROM project WHERE id=$1")
                .bind(matter.project)
                .fetch_one(matter.pg.pool())
                .await
                .unwrap();
            crate::firms::set_calendar_owner(
                db,
                crate::persons::Role::Owner,
                None,
                firm,
                cloud::calendar::FAKE_CALENDAR_OWNER,
            )
            .await
            .unwrap();
            let id = ensure(db, matter.project, calendar).await.unwrap();
            assert_eq!(id.outcome, CalendarOutcome::Created);
            let id = matter.calendar_id().await;
            let backed_up = || super::backup_events(db, matter.project, calendar);
            let archived = async || {
                let snapshot: String = sqlx::query_scalar("SELECT pg_current_snapshot()::text")
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
                super::confirm_archived_calendars(pg, &snapshot, uuid::Uuid::now_v7())
                    .await
                    .unwrap();
            };
            let events = vec![backup("second", "1"), backup("first", "1")];
            calendar.inner.set_event_backups(&id, events.clone());
            assert_eq!(backed_up().await.unwrap(), 2);

            // One revision cannot carry two bodies.
            let mut rewritten = backup("first", "1");
            rewritten.ics = backup("other", "1").ics;
            calendar.inner.set_event_backups(&id, vec![rewritten]);
            assert!(matches!(
                backed_up().await,
                Err(super::ProjectCalendarError::Calendar(
                    cloud::calendar::CalendarError::InvalidEventBackup
                ))
            ));
            calendar.inner.set_event_backups(&id, events.clone());

            matter.execute("UPDATE project SET status='closed'").await;
            assert_eq!(backed_up().await.unwrap(), 0);
            archived().await;
            *calendar.late.lock().unwrap() = Some(vec![backup("late", "1")]);
            let refused = backed_up().await.unwrap_err().to_string();
            assert!(refused.contains("changed during the closing backup"));
            assert!(calendar.inner.calendar_exists(&id).await.unwrap());

            // Google deletes the calendar but the answer never arrives.
            calendar.inner.set_event_backups(&id, events);
            calendar.fail(&["delete_calendar"]);
            assert!(backed_up().await.is_err());
            assert_eq!(matter.calendar_id().await, id);
            let etag = calendar.inner.calendar_etag(&id).await.unwrap().unwrap();
            calendar.inner.delete_calendar(&id, &etag).await.unwrap();
            calendar.fail(&[]);
            assert_eq!(backed_up().await.unwrap(), 0);
            let project = projects::find_by_id(db, matter.project).await.unwrap();
            assert!(project.unwrap().calendar_id.is_none());
            let retired: bool = sqlx::query_scalar(
                "SELECT deleted_at IS NOT NULL FROM project_calendar_retirement",
            )
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert!(retired);
        })
        .await;
    }

    #[tokio::test]
    async fn an_unverified_participant_gets_no_grant_and_is_named() {
        use super::participant_access::{
            participant_calendar_access, participant_calendar_assignments,
        };
        use crate::deadline_calendar::fault_tests::Matter;
        crate::test_support::with_postgres(async {
            let matter = Matter::open().await;
            let (db, calendar) = (&matter.db, &matter.calendar);
            let firm: uuid::Uuid = sqlx::query_scalar("SELECT firm_id FROM project WHERE id=$1")
                .bind(matter.project)
                .fetch_one(matter.pg.pool())
                .await
                .unwrap();
            crate::firms::set_calendar_owner(
                db,
                crate::persons::Role::Owner,
                None,
                firm,
                cloud::calendar::FAKE_CALENDAR_OWNER,
            )
            .await
            .unwrap();
            let person = matter.lawyer().await;
            ensure(db, matter.project, calendar).await.unwrap();
            let project = projects::find_by_id(db, matter.project).await.unwrap();
            let project = project.unwrap();
            let id = matter.calendar_id().await;

            calendar.fail(&["verify_workspace_member"]);
            let named = |error: super::ProjectCalendarError| {
                let expected = format!("Calendar readback failed for Person {person}: ");
                assert!(error.to_string().starts_with(&expected), "{error}");
            };
            let synced = super::sync_membership(db, matter.project, calendar).await;
            named(synced.unwrap_err());
            let guests = super::deadline_guests(&project, &id, calendar).await;
            named(guests.unwrap_err());

            let access = async |apply: bool| {
                let mut found = participant_calendar_assignments(firm, person, None)
                    .await
                    .unwrap();
                let row = participant_calendar_access(
                    firm,
                    person,
                    found.remove(0),
                    Some(calendar),
                    apply,
                )
                .await
                .unwrap();
                serde_json::to_value(row).unwrap()["provider_access"].clone()
            };
            assert_eq!(access(true).await, "workspace_member_unverified");
            calendar.fail(&["members"]);
            assert_eq!(access(false).await, "acl_unavailable");
            let grants: i64 = sqlx::query_scalar("SELECT count(*) FROM project_calendar_grant")
                .fetch_one(matter.pg.pool())
                .await
                .unwrap();
            assert_eq!(grants, 0);
            assert!(!calendar
                .inner
                .sharing(&id)
                .contains_key("sample@calendar.test"));
        })
        .await;
    }
}
