//! Project-scoped Deadline rows (`project_deadlines`).
//!
//! A write stores the due instant the caller named. It never counts court
//! days. Complete, cancel, and reopen change `status`; they keep the row.

use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::postgres::project_deadlines::{Normalized, StoredDeadline};
pub use model::project_deadlines::{
    optional_category, readable_date, zone_name, AuthorityKind, CalendarRole, Category, Due, DueOn,
    DueOnInput, EffortSource, FilingRecord, Hearing, SchedulingPolicy, AUTHORITY_KINDS,
    CALENDAR_ROLES, CATEGORIES,
};

pub const STATUS_OPEN: &str = "open";
pub const STATUS_COMPLETE: &str = "complete";
pub const STATUS_CANCELLED: &str = "cancelled";

pub const MAX_TITLE_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deadline {
    pub id: Uuid,
    pub project_id: Uuid,
    /// A short name for what is due; rows written before titles existed have none.
    pub title: Option<String>,
    pub description: Option<String>,
    pub due_at: String,
    pub due_on: Option<DueOn>,
    pub hearing: Option<Hearing>,
    #[serde(default)]
    pub effort_minutes: i32,
    pub effort_source: Option<EffortSource>,
    /// The e-filing system, filing code, and court-filing skill of the paper this Deadline tracks.
    #[serde(default)]
    pub filing: Option<FilingRecord>,
    pub authority_kind: String,
    pub authority: String,
    pub source: String,
    pub source_document_id: Option<Uuid>,
    pub owner_person_id: Option<Uuid>,
    pub status: String,
    pub calendar_role: String,
    /// What kind of date this is: `court`, `hearing`, `discovery`, or
    /// `internal`. Rows written before categories existed have none.
    pub category: Option<String>,
    pub internal_lead_days: Option<i64>,
    pub client_lead_days: Option<i64>,
    pub replay_key: Option<String>,
    pub inserted_at: String,
    pub updated_at: String,
    /// Monotonic RFC 5545 revision; absent on historical rows.
    pub calendar_sequence: Option<i64>,
    #[serde(default)]
    pub calendar_review_pending: bool,
    /// The accepted E-Filing Transaction that completed this filing Deadline.
    #[serde(default)]
    pub satisfied_by_efiling_id: Option<Uuid>,
}

/// One page of upcoming open Deadlines, the offset actually read, and the
/// matching total so a table can say "Page X of Y".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadlinePage {
    pub rows: Vec<Deadline>,
    /// Rows skipped, snapped to `limit` and clamped to the last page.
    pub offset: i64,
    /// Matching open Deadlines, including rows on other pages.
    pub total: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum DeadlineError {
    #[error(transparent)]
    Project(#[from] crate::projects::ProjectStoreError),
    #[error(transparent)]
    Postgres(#[from] crate::postgres::matter::MatterAuthorityError),
    #[error("deadline changed concurrently; retry the operation")]
    Conflict,
    #[error("{0}")]
    Invalid(String),
    #[error("no such deadline")]
    NotFound,
    #[error("writing a deadline returned no usable row")]
    WriteReturnedNothing,
}

#[derive(Debug, Clone)]
pub struct NewDeadline {
    pub project_id: Uuid,
    pub title: Option<String>,
    pub description: Option<String>,
    pub due_at: String,
    pub due_on: Option<DueOn>,
    pub hearing: Option<Hearing>,
    pub effort_minutes: Option<i32>,
    pub filing: Option<FilingRecord>,
    pub authority_kind: String,
    pub authority: String,
    pub source: String,
    pub source_document_id: Option<Uuid>,
    pub owner_person_id: Option<Uuid>,
    pub calendar_role: String,
    /// What kind of date this is. When absent, creation settles it from the
    /// calendar role and authority kind and refuses when neither does.
    pub category: Option<String>,
    pub internal_lead_days: Option<i64>,
    pub client_lead_days: Option<i64>,
    pub replay_key: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DeadlinePatch {
    /// `Some(None)` clears the title.
    pub title: Option<Option<String>>,
    pub description: Option<Option<String>>,
    pub due_at: Option<String>,
    pub due_on: Option<DueOn>,
    pub hearing: Option<Hearing>,
    pub effort_minutes: Option<i32>,
    /// `Some(None)` clears the filing record.
    pub filing: Option<Option<FilingRecord>>,
    pub authority_kind: Option<String>,
    pub authority: Option<String>,
    pub source: Option<String>,
    pub source_document_id: Option<Option<Uuid>>,
    pub owner_person_id: Option<Option<Uuid>>,
    pub calendar_role: Option<String>,
    /// `Some(None)` clears the category.
    pub category: Option<Option<String>>,
    pub internal_lead_days: Option<Option<i64>>,
    pub client_lead_days: Option<Option<i64>>,
}

#[derive(Clone, Copy)]
struct DeadlineInput<'a> {
    title: Option<&'a str>,
    description: Option<&'a str>,
    due_at: &'a str,
    due_on: Option<&'a DueOn>,
    hearing: Option<&'a Hearing>,
    effort_minutes: Option<i32>,
    filing: Option<&'a FilingRecord>,
    authority_kind: &'a str,
    authority: &'a str,
    source: &'a str,
    calendar_role: &'a str,
    category: Option<&'a str>,
    internal_lead_days: Option<i64>,
    client_lead_days: Option<i64>,
    replay_key: Option<&'a str>,
}

fn normalized_time(
    due_at: &str,
    due_on: Option<&DueOn>,
    hearing: Option<&Hearing>,
    calendar_role: &str,
    category: Option<&str>,
) -> Result<DateTime<FixedOffset>, DeadlineError> {
    let due_at = DateTime::<FixedOffset>::parse_from_rfc3339(due_at.trim()).map_err(|_| {
        DeadlineError::Invalid(
            "due_at must be an RFC 3339 timestamp with an explicit offset".into(),
        )
    })?;
    let is_hearing = model::project_deadlines::is_appearance(
        calendar_role,
        category.and_then(|value| value.trim().parse().ok()),
    );
    if hearing.is_some() && !is_hearing {
        return Err(DeadlineError::Invalid(
            "appearance details require an appearance role or category".into(),
        ));
    }
    if matches!(category.map(str::trim), Some("trial_day" | "deposition")) && hearing.is_none() {
        return Err(DeadlineError::Invalid(
            "trial and deposition details are required".into(),
        ));
    }
    if let Some(details) = hearing {
        details
            .validate_appearance(category.and_then(|value| value.trim().parse().ok()), due_at)
            .map_err(|error| DeadlineError::Invalid(error.into()))?;
        if details.minutes() > 1440 {
            return Err(DeadlineError::Invalid(
                "an appearance may last at most 1440 minutes".into(),
            ));
        }
        let duration = chrono::Duration::minutes(i64::from(details.minutes()));
        if due_at.checked_add_signed(duration).is_none() {
            return Err(DeadlineError::Invalid(
                "hearing end is outside the supported calendar range".into(),
            ));
        }
    }
    if let Some(date) = due_on {
        let civil = date
            .instant()
            .map_err(|error| DeadlineError::Invalid(error.into()))?;
        if civil != due_at {
            return Err(DeadlineError::Invalid("due_at and due_on disagree".into()));
        }
        if is_hearing {
            return Err(DeadlineError::Invalid(
                "an appearance requires a scheduled start time".into(),
            ));
        }
    }
    Ok(due_at)
}

fn lead_days(internal: Option<i64>, client: Option<i64>) -> Result<(), DeadlineError> {
    for (name, days) in [
        ("internal_lead_days", internal),
        ("client_lead_days", client),
    ] {
        if days.is_some_and(|days| days < 0) {
            return Err(DeadlineError::Invalid(format!(
                "{name} must be zero or more days"
            )));
        }
    }
    match (internal, client) {
        (None, Some(_)) => Err(DeadlineError::Invalid(
            "a client lead time requires an internal lead time".into(),
        )),
        (Some(internal), Some(client)) if internal < client => Err(DeadlineError::Invalid(
            "the internal lead time must be at least the client lead time".into(),
        )),
        _ => Ok(()),
    }
}

fn normalize(input: &DeadlineInput<'_>) -> Result<Normalized, DeadlineError> {
    let DeadlineInput {
        title,
        description,
        due_at,
        due_on,
        hearing,
        effort_minutes,
        filing,
        authority_kind,
        authority,
        source,
        calendar_role,
        category,
        internal_lead_days,
        client_lead_days,
        replay_key,
    } = *input;
    let due_at = normalized_time(due_at, due_on, hearing, calendar_role, category)?;
    let filing = filing
        .cloned()
        .map(FilingRecord::validate)
        .transpose()
        .map_err(|reason| DeadlineError::Invalid(format!("filing: {reason}")))?;
    if !AUTHORITY_KINDS.contains(&authority_kind) {
        return Err(DeadlineError::Invalid(format!(
            "authority_kind must be one of {}",
            AUTHORITY_KINDS.join(", ")
        )));
    }
    let authority = authority.trim().to_string();
    if matches!(authority_kind, "statute" | "court_rule" | "case_law") && authority.is_empty() {
        return Err(DeadlineError::Invalid(
            "a statute or court_rule deadline requires an authority citation".into(),
        ));
    }
    if !CALENDAR_ROLES.contains(&calendar_role) {
        return Err(DeadlineError::Invalid(format!(
            "calendar_role must be one of {}",
            CALENDAR_ROLES.join(", ")
        )));
    }
    let category = category.map(str::trim).filter(|value| !value.is_empty());
    if category.is_some_and(|value| !CATEGORIES.contains(&value)) {
        return Err(DeadlineError::Invalid(format!(
            "category must be one of {}",
            CATEGORIES.join(", ")
        )));
    }
    lead_days(internal_lead_days, client_lead_days)?;
    let source = {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            "lawyer".to_string()
        } else {
            trimmed.to_string()
        }
    };
    let title = title.map(str::trim).filter(|title| !title.is_empty());
    if title.is_some_and(|title| title.chars().count() > MAX_TITLE_CHARS) {
        return Err(DeadlineError::Invalid(format!(
            "title must be at most {MAX_TITLE_CHARS} characters"
        )));
    }
    let replay_key = replay_key.map(str::trim).filter(|key| !key.is_empty());
    Ok(Normalized {
        title: title.map(str::to_string),
        description: description
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        due_at: due_at.to_rfc3339(),
        due_on: due_on.cloned(),
        hearing: hearing.cloned(),
        effort_minutes,
        filing,
        authority_kind: authority_kind.to_string(),
        authority,
        source,
        calendar_role: calendar_role.to_string(),
        category: category.map(str::to_string),
        internal_lead_days,
        client_lead_days,
        replay_key: replay_key.map(str::to_string),
    })
}

/// Only appearances — hearings and conversations with a client — hold a
/// timed slot on the calendar. Any other new or rescheduled Deadline stores
/// its local date and cutoff, so it shows as an all-day item that keeps the
/// exact instant. Rows already saved keep their form until rescheduled.
async fn settle_all_day(
    application_store: &ApplicationStore,
    project_id: Uuid,
    normalized: &mut Normalized,
) -> Result<(), DeadlineError> {
    let category = normalized
        .category
        .as_deref()
        .and_then(|value| value.parse().ok());
    if normalized.due_on.is_some()
        || model::project_deadlines::is_appearance(&normalized.calendar_role, category)
    {
        return Ok(());
    }
    // Whole-second instants only: a sub-second time is a machine record, not a cutoff.
    let Some(at) = DateTime::parse_from_rfc3339(&normalized.due_at)
        .ok()
        .filter(|at| at.timestamp_subsec_nanos() == 0)
    else {
        return Ok(());
    };
    let project = crate::projects::find_by_id(application_store, project_id)
        .await?
        .ok_or(DeadlineError::NotFound)?;
    let zone = crate::projects::calendar_timezone(application_store, &project).await?;
    normalized.due_on = DueOn::from_instant(at, zone);
    Ok(())
}

/// The category creation settles on when the caller names none: a hearing
/// role is a hearing date, an internal authority is an internal target, and
/// everything else is the caller's to choose — `court` and `discovery` are
/// never guessed.
fn settle_category(
    calendar_role: &str,
    authority_kind: &str,
) -> Result<Option<String>, DeadlineError> {
    if calendar_role == "hearing" {
        return Ok(Some("hearing".to_string()));
    }
    if authority_kind == "internal" {
        return Ok(Some("internal".to_string()));
    }
    Err(DeadlineError::Invalid(format!(
        "a deadline with this calendar role and authority needs a category: pass one of {}",
        CATEGORIES.join(", ")
    )))
}

async fn require_links(
    application_store: &ApplicationStore,
    project_id: Uuid,
    source_document_id: Option<Uuid>,
    owner_person_id: Option<Uuid>,
) -> Result<(), DeadlineError> {
    if crate::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| DeadlineError::Invalid(error.to_string()))?
        .is_none()
    {
        return Err(DeadlineError::Invalid("no such Project".into()));
    }
    if let Some(document_id) = source_document_id {
        let asset = crate::assets::find_by_id(application_store, document_id)
            .await
            .map_err(|error| DeadlineError::Invalid(error.to_string()))?;
        let Some(asset) = asset else {
            return Err(DeadlineError::Invalid("no such source document".into()));
        };
        if asset.project_id != Some(project_id) {
            return Err(DeadlineError::Invalid(
                "source document is not on this Project".into(),
            ));
        }
    }
    if let Some(person_id) = owner_person_id {
        if crate::persons::find_by_id(application_store, person_id)
            .await
            .map_err(|error| DeadlineError::Invalid(error.to_string()))?
            .is_none()
        {
            return Err(DeadlineError::Invalid("no such owner".into()));
        }
    }
    Ok(())
}

/// Read the Firm's internal calendar policy independently of calendar integration status.
pub async fn scheduling_policy(
    firm_id: Option<Uuid>,
) -> Result<model::project_deadlines::SchedulingPolicy, DeadlineError> {
    use crate::postgres::matter::MatterAuthorityError as PgError;
    use model::project_deadlines::SchedulingPolicy;
    let Some(firm_id) = firm_id else {
        return Ok(SchedulingPolicy::default());
    };
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    let settings = sqlx::query_as::<_, (i32, String, sqlx::types::Json<model::project_deadlines::HearingPolicy>)>(
        "SELECT deadline_buffer_minutes, deadline_end_of_business, hearing_policy FROM firm_calendar_settings WHERE firm_id = $1",
    )
    .bind(firm_id)
    .fetch_optional(pg.pool())
    .await
    .map_err(PgError::from)?;
    settings.map_or_else(
        || Ok(SchedulingPolicy::default()),
        |(buffer, end, sqlx::types::Json(hearing))| {
            let end = end.parse().map_err(|_| {
                DeadlineError::Invalid("invalid stored end-of-business time".into())
            })?;
            let hearing = hearing
                .validate()
                .map_err(|error| DeadlineError::Invalid(error.into()))?;
            SchedulingPolicy::new(i64::from(buffer), end)
                .map(|policy| policy.with_hearing_policy(hearing))
                .map_err(|error| DeadlineError::Invalid(error.into()))
        },
    )
}

impl Deadline {
    #[must_use]
    pub fn work(
        &self,
        policy: model::project_deadlines::SchedulingPolicy,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Option<model::deadline_schedule::Work> {
        if self.status != STATUS_OPEN
            || self.calendar_review_pending
            || self.calendar_role == "opponent"
            || self.effort_minutes == 0
        {
            return None;
        }
        let due = self.due_at.parse().ok()?;
        let target = if model::project_deadlines::is_appearance(
            &self.calendar_role,
            self.category
                .as_deref()
                .and_then(|value| value.parse().ok()),
        ) {
            self.buffered_window(policy)?.0
        } else {
            policy.submit_by(due, self.due_on.as_ref())?
        };
        Some(model::deadline_schedule::Work::new(
            self.id,
            target.to_utc(),
            now,
            self.internal_lead_days,
            self.effort_minutes,
            policy.buffer_minutes(),
        ))
    }

    #[must_use]
    pub fn is_court_hearing(&self) -> bool {
        model::project_deadlines::is_court_hearing(
            &self.calendar_role,
            self.category
                .as_deref()
                .and_then(|value| value.parse().ok()),
        )
    }

    #[must_use]
    pub fn buffered_window(
        &self,
        policy: model::project_deadlines::SchedulingPolicy,
    ) -> Option<(DateTime<FixedOffset>, DateTime<FixedOffset>)> {
        if self.status != STATUS_OPEN
            || self.calendar_review_pending
            || !model::project_deadlines::is_appearance(
                &self.calendar_role,
                self.category
                    .as_deref()
                    .and_then(|category| category.parse().ok()),
            )
        {
            return None;
        }
        self.appearance_window(self.due_at.parse().ok()?, policy)
    }

    pub(crate) fn appearance_window(
        &self,
        start: DateTime<FixedOffset>,
        policy: SchedulingPolicy,
    ) -> Option<(DateTime<FixedOffset>, DateTime<FixedOffset>)> {
        if self.is_court_hearing() {
            policy.hearing(start, self.hearing.as_ref())
        } else {
            policy.appearance(start, self.hearing.as_ref().map_or(60, Hearing::minutes))
        }
    }
}

/// Deadlines on one Project, earliest due instant first.
pub async fn list(
    _application_store: &ApplicationStore,
    project_id: Uuid,
) -> Result<Vec<Deadline>, DeadlineError> {
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    Ok(crate::postgres::matter::select(
        &pg,
        "project_deadlines",
        serde_json::json!({"project_id": project_id}),
        &["due_at", "id"],
    )
    .await?)
}

/// Predicates for the cross-Project batch read. An absent status set keeps
/// every status; present ones name it exactly (`open`, `complete`,
/// `cancelled`). The window bounds are instants compared against `due_at`
/// in UTC, half-open `[due_from, due_to)` with absent bounds open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchFilter {
    pub statuses: Option<Vec<String>>,
    pub due_from: Option<DateTime<Utc>>,
    pub due_to: Option<DateTime<Utc>>,
}

impl BatchFilter {
    /// The open-status default the lawyer's deadline views use.
    #[must_use]
    pub fn open_only() -> Self {
        Self {
            statuses: Some(vec![STATUS_OPEN.to_owned()]),
            ..Self::default()
        }
    }
}

/// Deadlines across the authorized Project ids under one filter, earliest
/// due instant first: one statement for the whole workbench rather than one
/// per Project. The caller owns the Firm boundary — every passed id is
/// read, and a Project whose rows all miss the filter contributes nothing
/// here (the route keeps it in the inventory it returns).
pub async fn filtered_for_projects(
    project_ids: &[Uuid],
    filter: &BatchFilter,
) -> Result<Vec<Deadline>, DeadlineError> {
    if project_ids.is_empty() {
        return Ok(Vec::new());
    }
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT to_jsonb(d)
         FROM project_deadlines d
         WHERE d.project_id = ANY($1::uuid[])
           AND ($2::text[] = '{}' OR d.status = ANY($2::text[]))
           AND ($3::timestamptz IS NULL OR d.due_at >= $3::timestamptz)
           AND ($4::timestamptz IS NULL OR d.due_at < $4::timestamptz)
         ORDER BY d.due_at, d.id",
    )
    .bind(project_ids)
    .bind(filter.statuses.clone().unwrap_or_default())
    .bind(filter.due_from)
    .bind(filter.due_to)
    .fetch_all(pg.pool())
    .await
    .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
    rows.into_iter()
        .map(serde_json::from_value)
        .collect::<Result<Vec<Deadline>, _>>()
        .map_err(|error| DeadlineError::Invalid(error.to_string()))
}

/// Open Deadlines across `project_ids`, earliest due instant first: one
/// statement for the whole workbench rather than one per Project.
pub async fn open_for_projects(project_ids: &[Uuid]) -> Result<Vec<Deadline>, DeadlineError> {
    filtered_for_projects(project_ids, &BatchFilter::open_only()).await
}

/// All recorded Deadlines across the authorized Project ids, including
/// completed and cancelled rows used by the cross-Project status filter.
pub async fn list_for_projects(project_ids: &[Uuid]) -> Result<Vec<Deadline>, DeadlineError> {
    filtered_for_projects(project_ids, &BatchFilter::default()).await
}

/// Page upcoming open Deadlines across visible Projects. `offset` is the
/// JSON:API `page[offset]` (rows to skip). The read counts the match, snaps
/// the offset onto a page boundary, and clamps it to the last page.
pub async fn upcoming_page_for_projects(
    project_ids: &[Uuid],
    today: chrono::NaiveDate,
    limit: i64,
    offset: i64,
) -> Result<DeadlinePage, DeadlineError> {
    if project_ids.is_empty() {
        return Ok(DeadlinePage {
            rows: Vec::new(),
            offset: 0,
            total: 0,
        });
    }
    if !(1..=100).contains(&limit) || offset < 0 {
        return Err(DeadlineError::Invalid("deadline page".into()));
    }
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    let result: (i64, i64, Option<serde_json::Value>) = sqlx::query_as(
        "WITH matching AS (
             SELECT to_jsonb(d) AS row, due_at, id
             FROM project_deadlines d
             WHERE status = 'open' AND project_id = ANY($1::uuid[])
               AND due_at >= ($2::date::timestamp AT TIME ZONE 'UTC')
         ),
         bounds AS (
             SELECT count(*)::bigint AS total,
                    CASE WHEN count(*) = 0 THEN 0
                         ELSE LEAST(($4::bigint / $3) * $3, ((count(*) - 1) / $3) * $3)
                    END AS used_offset
             FROM matching
         ),
         page AS (
             SELECT row, due_at, id FROM matching
             ORDER BY due_at, id
             LIMIT $3 OFFSET (SELECT used_offset FROM bounds)
         )
         SELECT (SELECT total FROM bounds),
                (SELECT used_offset FROM bounds),
                (SELECT jsonb_agg(row ORDER BY due_at, id) FROM page)",
    )
    .bind(project_ids)
    .bind(today)
    .bind(limit)
    .bind(offset)
    .fetch_one(pg.pool())
    .await
    .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
    let (total, used_offset, rows) = result;
    let rows = rows
        .map(serde_json::from_value)
        .transpose()
        .map_err(crate::postgres::matter::MatterAuthorityError::from)?
        .unwrap_or_default();
    Ok(DeadlinePage {
        rows,
        offset: used_offset,
        total,
    })
}

/// Earliest upcoming open Deadline per Project for the dashboard's compact
/// Project list. The lateral lookup stops at the first indexed row per Project.
pub async fn next_upcoming_date_by_project(
    project_ids: &[Uuid],
    today: chrono::NaiveDate,
) -> Result<std::collections::HashMap<Uuid, String>, DeadlineError> {
    if project_ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    let rows: Vec<(Uuid, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT visible.id, next_due.due_at
         FROM unnest($1::uuid[]) AS visible(id)
         CROSS JOIN LATERAL (
             SELECT due_at
             FROM project_deadlines
             WHERE project_id = visible.id AND status = 'open'
               AND due_at >= ($2::date::timestamp AT TIME ZONE 'UTC')
             ORDER BY due_at, id
             LIMIT 1
         ) AS next_due",
    )
    .bind(project_ids)
    .bind(today)
    .fetch_all(pg.pool())
    .await
    .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
    Ok(rows
        .into_iter()
        .map(|(project_id, due_at)| (project_id, due_at.date_naive().to_string()))
        .collect())
}

pub async fn find(
    _application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
) -> Result<Option<Deadline>, DeadlineError> {
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    Ok(crate::postgres::matter::find(
        &pg,
        "project_deadlines",
        serde_json::json!({"id": id, "project_id": project_id}),
    )
    .await?)
}

/// One Deadline by its id alone, whatever matter it is on: the drawer's address names only the item. The caller checks
/// the reader may see that matter.
///
/// # Errors
/// PostgreSQL is unavailable or refuses the read.
pub async fn find_by_id(
    _application_store: &ApplicationStore,
    id: Uuid,
) -> Result<Option<Deadline>, DeadlineError> {
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    Ok(
        crate::postgres::matter::find(&pg, "project_deadlines", serde_json::json!({"id": id}))
            .await?,
    )
}

/// One recorded change to a deadline, newest last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadlineEvent {
    pub occurred_at: DateTime<Utc>,
    pub actor_person_id: Option<Uuid>,
    /// Where the change came from when the writer said so: "google" for an edit made in Google Calendar.
    pub source: Option<String>,
    /// What changed, in words: "Created", "Date changed", "Completed".
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<serde_json::Value>,
}

/// A deadline's history, oldest first.
///
/// # Errors
/// PostgreSQL is unavailable or refuses the read.
pub async fn history(
    _application_store: &ApplicationStore,
    deadline_id: Uuid,
) -> Result<Vec<DeadlineEvent>, DeadlineError> {
    use sqlx::Row as _;
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    let rows = sqlx::query(
        "SELECT occurred_at, actor_person_id, source, before_state, after_state FROM project_deadline_events \
         WHERE deadline_id=$1 ORDER BY occurred_at, id",
    )
    .bind(deadline_id)
    .fetch_all(pg.pool())
    .await
    .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
    rows.iter()
        .map(|row| {
            let before: Option<serde_json::Value> = row.try_get("before_state")?;
            let after: serde_json::Value = row.try_get("after_state")?;
            Ok(DeadlineEvent {
                occurred_at: row.try_get("occurred_at")?,
                actor_person_id: row.try_get("actor_person_id")?,
                source: row.try_get("source")?,
                verification: after.get("verification").cloned(),
                changes: describe_change(before.as_ref(), &after),
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(|error| crate::postgres::matter::MatterAuthorityError::from(error).into())
}

/// Name who made the change just recorded for `deadline_id`, and where. The trigger writes each event inside the
/// store's own statement, which knows no person; the portal stamps the signed-in lawyer onto the newest unsigned
/// event of the last minute right after its write returns.
pub async fn stamp_latest_event(
    _application_store: &ApplicationStore,
    deadline_id: Uuid,
    actor_person_id: Uuid,
    source: &str,
) -> Result<(), DeadlineError> {
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    sqlx::query(
        "UPDATE project_deadline_events SET actor_person_id=$2, source=coalesce(source, $3) WHERE id = (\
         SELECT id FROM project_deadline_events WHERE deadline_id=$1 AND actor_person_id IS NULL \
         AND occurred_at > statement_timestamp() - interval '1 minute' ORDER BY occurred_at DESC, id DESC LIMIT 1)",
    )
    .bind(deadline_id)
    .bind(actor_person_id)
    .bind(source)
    .execute(pg.pool())
    .await
    .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
    Ok(())
}

/// Mark the newest unsigned history entry of a Deadline as a change made in Google Calendar.
///
/// # Errors
/// PostgreSQL refuses the write.
pub async fn mark_latest_event_google(deadline_id: Uuid) -> Result<(), DeadlineError> {
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    sqlx::query(
        "UPDATE project_deadline_events SET source='google' WHERE id = (\
         SELECT id FROM project_deadline_events WHERE deadline_id=$1 AND actor_person_id IS NULL \
         AND occurred_at > statement_timestamp() - interval '1 minute' ORDER BY occurred_at DESC, id DESC LIMIT 1)",
    )
    .bind(deadline_id)
    .execute(pg.pool())
    .await
    .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
    Ok(())
}

/// Give each open Deadline saved before all-day dates (Waleed, 2026-12-05) that is not an appearance its civil date,
/// so it shows all day on its matter's Google Calendar rather than at its cutoff instant. The instant is unchanged.
/// A row saved before then has no recorded history, which began in the same release; a row with history that has no
/// date is one a lawyer set at a time, and stays timed. Returns what could not be converted.
pub async fn settle_saved_all_day(
    application_store: &ApplicationStore,
    project_id: Uuid,
) -> Result<Vec<String>, DeadlineError> {
    let mut failures = Vec::new();
    for row in list(application_store, project_id).await? {
        let category = row.category.as_deref().and_then(|value| value.parse().ok());
        let whole_second = DateTime::parse_from_rfc3339(row.due_at.trim())
            .is_ok_and(|at| at.timestamp_subsec_nanos() == 0);
        if row.status != STATUS_OPEN
            || row.due_on.is_some()
            || row.calendar_review_pending
            || !whole_second
            || model::project_deadlines::is_appearance(&row.calendar_role, category)
            || !history(application_store, row.id).await?.is_empty()
        {
            continue;
        }
        let patch = DeadlinePatch {
            due_at: Some(row.due_at.clone()),
            ..DeadlinePatch::default()
        };
        // The instant stays the same, so the court-date proposal guard has nothing to review.
        if let Err(error) = update_as(application_store, project_id, row.id, &patch, true).await {
            failures.push(format!("deadline {}: all-day date: {error}", row.id));
        }
    }
    Ok(failures)
}

/// Whether a deadline is a hearing or other appearance, which always has a time, from its stored role and category.
#[must_use]
pub fn is_appearance_role(role: &str, category: Option<&str>) -> bool {
    model::project_deadlines::is_appearance(role, category.and_then(|value| value.parse().ok()))
}

/// The change between two recorded states, in the words the drawer shows.
#[must_use]
pub fn describe_change(
    before: Option<&serde_json::Value>,
    after: &serde_json::Value,
) -> Vec<String> {
    let Some(before) = before else {
        return vec!["Created".into()];
    };
    let changed = |key: &str| before.get(key) != after.get(key);
    let mut out = Vec::new();
    if changed("status") {
        out.push(
            match after.get("status").and_then(serde_json::Value::as_str) {
                Some(STATUS_COMPLETE) => "Completed",
                Some(STATUS_CANCELLED) => "Deleted",
                _ => "Reopened",
            }
            .into(),
        );
    }
    if changed("due_at") || changed("due_on") {
        out.push("Date changed".into());
    }
    if changed("hearing") {
        let field = |state: &serde_json::Value, key: &str| {
            state
                .get("hearing")
                .and_then(|hearing| hearing.get(key))
                .cloned()
                .unwrap_or(serde_json::Value::Null)
        };
        let length = field(before, "duration_minutes") != field(after, "duration_minutes");
        // The other details a lawyer set; blank fields and an empty record read as no details.
        let without_length = |state: &serde_json::Value| {
            state
                .get("hearing")
                .and_then(serde_json::Value::as_object)
                .map(|hearing| {
                    hearing
                        .iter()
                        .filter(|(key, value)| *key != "duration_minutes" && !value.is_null())
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect::<serde_json::Map<_, _>>()
                })
                .unwrap_or_default()
        };
        if length {
            out.push("Length changed".into());
        }
        if without_length(before) != without_length(after) {
            out.push("Court date details changed".into());
        }
    }
    if changed("title") {
        out.push("Title changed".into());
    }
    if changed("description") {
        out.push("Description changed".into());
    }
    if changed("category") {
        out.push("Kind changed".into());
    }
    if changed("owner_person_id") {
        out.push("Owner changed".into());
    }
    if changed("authority_kind") || changed("authority") {
        out.push("Authority changed".into());
    }
    // Rows recorded before effort was tracked carry no effort; their absence is not a change.
    if before.get("effort_minutes").is_some() && changed("effort_minutes") {
        out.push("Effort changed".into());
    }
    out
}

pub(crate) async fn find_replay(
    _application_store: &ApplicationStore,
    project_id: Uuid,
    replay_key: &str,
) -> Result<Option<Deadline>, DeadlineError> {
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    Ok(crate::postgres::matter::find(
        &pg,
        "project_deadlines",
        serde_json::json!({"project_id": project_id, "replay_key": replay_key}),
    )
    .await?)
}

async fn persist(
    application_store: &ApplicationStore,
    id: Uuid,
    project_id: Uuid,
    stored: &StoredDeadline<'_>,
) -> Result<Deadline, DeadlineError> {
    persist_reviewed(application_store, id, project_id, stored, false).await
}

/// [`persist`], with `reviewed` set when a lawyer made the change directly, so a court date moves at once.
async fn persist_reviewed(
    application_store: &ApplicationStore,
    id: Uuid,
    project_id: Uuid,
    stored: &StoredDeadline<'_>,
    reviewed: bool,
) -> Result<Deadline, DeadlineError> {
    persist_as(application_store, id, project_id, stored, reviewed, None).await
}

/// [`persist`], naming the lawyer who confirmed it, so an appearance publishes its preparation Tasks.
async fn persist_as(
    _application_store: &ApplicationStore,
    id: Uuid,
    project_id: Uuid,
    stored: &StoredDeadline<'_>,
    reviewed: bool,
    actor: Option<Uuid>,
) -> Result<Deadline, DeadlineError> {
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    crate::postgres::project_deadlines::persist(&pg, id, project_id, stored, reviewed, actor).await
}

/// Docket a configured claim's civil filing date once and complete it when filing is recorded.
pub(crate) async fn record_claim_filing(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
    claim: Uuid,
    due_on: Option<DueOn>,
    filed: bool,
) -> Result<(), DeadlineError> {
    use crate::postgres::{matter::MatterAuthorityError as PgError, project_deadlines::persist_on};

    if due_on.is_none() && !filed {
        return Ok(());
    }
    // Match the lock order used by ordinary Deadline writes before reading its row.
    sqlx::query("SELECT pg_advisory_xact_lock(1312902739, hashtext($1::text))")
        .bind(project)
        .execute(&mut *connection)
        .await
        .map_err(PgError::from)?;
    let replay_key = format!("legal-plan-claim:{claim}");
    let existing = sqlx::query_scalar::<_, sqlx::types::Json<Deadline>>(
        "SELECT to_jsonb(d) FROM project_deadlines d
         WHERE project_id=$1 AND replay_key=$2 FOR UPDATE",
    )
    .bind(project)
    .bind(&replay_key)
    .fetch_optional(&mut *connection)
    .await
    .map_err(PgError::from)?;
    if let Some(existing) = existing {
        let deadline = existing.0;
        if filed && deadline.status == STATUS_OPEN {
            let normalized = deadline_schedule(&deadline)?;
            persist_on(
                connection,
                deadline.id,
                project,
                &StoredDeadline {
                    normalized: &normalized,
                    source_document_id: deadline.source_document_id,
                    owner_person_id: deadline.owner_person_id,
                    status: STATUS_COMPLETE,
                    expected_status: Some(STATUS_OPEN),
                    expected_updated_at: Some(&deadline.updated_at),
                    inserted_at: &deadline.inserted_at,
                },
                false,
            )
            .await?;
        }
        return Ok(());
    }
    let Some(due_on) = due_on else {
        return Ok(());
    };
    let due_at = due_on
        .instant()
        .map_err(|error| DeadlineError::Invalid(error.into()))?
        .to_rfc3339();
    let normalized = normalize(&DeadlineInput {
        title: Some("Legal Plan Claim filing"),
        description: None,
        due_at: &due_at,
        due_on: Some(&due_on),
        hearing: None,
        effort_minutes: None,
        filing: None,
        authority_kind: "contract",
        authority: "Verified Legal Plan filing rule",
        source: "legal_plan_claim",
        calendar_role: "firm",
        category: Some("internal"),
        internal_lead_days: None,
        client_lead_days: None,
        replay_key: Some(&replay_key),
    })?;
    persist_on(
        connection,
        Uuid::now_v7(),
        project,
        &StoredDeadline {
            normalized: &normalized,
            source_document_id: None,
            owner_person_id: None,
            status: if filed { STATUS_COMPLETE } else { STATUS_OPEN },
            expected_status: None,
            expected_updated_at: None,
            inserted_at: &chrono::Utc::now().to_rfc3339(),
        },
        false,
    )
    .await?;
    Ok(())
}

/// An existing Deadline whose calendar zone survives a retry or reschedule.
#[derive(Clone, Copy, Debug)]
pub enum DeadlineIdentity<'a> {
    Id(Uuid),
    Replay(Option<&'a str>),
}

/// Freeze the Project default into a civil Deadline at the time of a scheduling write.
pub async fn resolve_due(
    application_store: &ApplicationStore,
    project_id: Uuid,
    identity: DeadlineIdentity<'_>,
    at: Option<&str>,
    on: Option<DueOnInput>,
) -> Result<(String, Option<DueOn>), DeadlineError> {
    let date = match on {
        Some(input) if at.is_none() => {
            let timezone = if let Some(zone) = input.timezone {
                zone
            } else {
                let existing = match identity {
                    DeadlineIdentity::Id(id) => find(application_store, project_id, id).await?,
                    DeadlineIdentity::Replay(Some(key)) => {
                        find_replay(application_store, project_id, key.trim()).await?
                    }
                    DeadlineIdentity::Replay(None) => None,
                };
                if let Some(saved) = existing.and_then(|row| row.due_on) {
                    saved.timezone
                } else {
                    let project = crate::projects::find_by_id(application_store, project_id)
                        .await?
                        .ok_or(DeadlineError::NotFound)?;
                    crate::projects::calendar_timezone(application_store, &project).await?
                }
            };
            Some(DueOn {
                date: input.date,
                timezone,
                cutoff: input.cutoff,
            })
        }
        Some(_) => {
            return Err(DeadlineError::Invalid(
                "supply exactly one of due_at and due_on".into(),
            ))
        }
        None => None,
    };
    Due::from_fields(at, date)
        .and_then(Due::into_fields)
        .map_err(|error| DeadlineError::Invalid(error.into()))
}

/// Create a Deadline and return the stored row. A `replay_key` that already
/// names a row on this Project updates that row instead of inserting another.
/// Cancelled rows refuse replay until explicitly reopened. Complete rows keep
/// their status while their fields update.
pub async fn create(
    application_store: &ApplicationStore,
    new: &NewDeadline,
) -> Result<Deadline, DeadlineError> {
    create_as(application_store, new, None).await
}

/// Attribute the creation of confirmed preparation Tasks to the acting lawyer.
pub async fn create_as(
    application_store: &ApplicationStore,
    new: &NewDeadline,
    actor: Option<Uuid>,
) -> Result<Deadline, DeadlineError> {
    create_reviewed(application_store, new, actor, false).await
}

/// [`create_as`], with `reviewed` set when an attorney enters the Deadline directly: a court date is then on the
/// calendar at once, with no Court date review (Rule 1: an attorney can always edit anything). An agent's or clerk's
/// court date still goes through a Deadline Proposal.
///
/// # Errors
/// As [`create_as`].
pub async fn create_reviewed(
    application_store: &ApplicationStore,
    new: &NewDeadline,
    actor: Option<Uuid>,
    reviewed: bool,
) -> Result<Deadline, DeadlineError> {
    let mut normalized = normalize(&DeadlineInput {
        title: new.title.as_deref(),
        description: new.description.as_deref(),
        due_at: &new.due_at,
        due_on: new.due_on.as_ref(),
        hearing: new.hearing.as_ref(),
        effort_minutes: new.effort_minutes,
        filing: new.filing.as_ref(),
        authority_kind: &new.authority_kind,
        authority: &new.authority,
        source: &new.source,
        calendar_role: &new.calendar_role,
        category: new.category.as_deref(),
        internal_lead_days: new.internal_lead_days,
        client_lead_days: new.client_lead_days,
        replay_key: new.replay_key.as_deref(),
    })?;
    if normalized.category.is_none() {
        normalized.category =
            settle_category(&normalized.calendar_role, &normalized.authority_kind)?;
    }
    settle_all_day(application_store, new.project_id, &mut normalized).await?;
    validate_preparation_review(&normalized, actor)?;
    require_links(
        application_store,
        new.project_id,
        new.source_document_id,
        new.owner_person_id,
    )
    .await?;
    if let Some(key) = &normalized.replay_key {
        if let Some(existing) = find_replay(application_store, new.project_id, key).await? {
            // A replay never converts a timed record already on the calendar.
            if existing.due_on.is_none() && new.due_on.is_none() {
                normalized.due_on = None;
            }
            if existing.status == STATUS_CANCELLED {
                return Err(DeadlineError::Invalid(format!(
                    "deadline {} is cancelled; use navigator project deadline reopen {} before replaying",
                    existing.id, existing.id
                )));
            }
            return persist_as(
                application_store,
                existing.id,
                new.project_id,
                &StoredDeadline {
                    normalized: &normalized,
                    source_document_id: new.source_document_id,
                    owner_person_id: new.owner_person_id,
                    expected_status: Some(&existing.status),
                    expected_updated_at: Some(&existing.updated_at),
                    status: &existing.status,
                    inserted_at: &existing.inserted_at,
                },
                reviewed,
                actor,
            )
            .await;
        }
    }
    // Two first attempts may both miss the replay lookup. Address the same
    // row even on a compatibility store without the PostgreSQL unique index.
    let id = normalized
        .replay_key
        .as_deref()
        .map_or_else(Uuid::now_v7, |key| {
            use sha2::{Digest, Sha256};
            let hash = Sha256::new()
                .chain_update(b"navigator/deadline-replay/v1")
                .chain_update(new.project_id.as_bytes())
                .chain_update(key.as_bytes())
                .finalize();
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&hash[..16]);
            uuid::Builder::from_custom_bytes(bytes).into_uuid()
        });
    let inserted_at = chrono::Utc::now().to_rfc3339();
    persist_as(
        application_store,
        id,
        new.project_id,
        &StoredDeadline {
            normalized: &normalized,
            source_document_id: new.source_document_id,
            owner_person_id: new.owner_person_id,
            expected_status: None,
            expected_updated_at: None,
            status: STATUS_OPEN,
            inserted_at: &inserted_at,
        },
        reviewed,
        actor,
    )
    .await
}

fn validate_preparation_review(
    normalized: &Normalized,
    actor: Option<Uuid>,
) -> Result<(), DeadlineError> {
    if normalized.category.as_deref() != Some("deposition") {
        return Ok(());
    }
    let prep = normalized
        .hearing
        .as_ref()
        .and_then(|details| details.prep.as_ref())
        .ok_or_else(|| {
            DeadlineError::Invalid(
                "review the deposition and explicitly accept or drop its preparation Tasks".into(),
            )
        })?;
    if !prep.is_empty() && actor.is_none() {
        return Err(DeadlineError::Invalid(
            "a signed-in lawyer must confirm the preparation Tasks".into(),
        ));
    }
    Ok(())
}

fn reviewed_source(
    draft: &model::deadline_proposals::Draft,
    citations: &[String],
) -> (AuthorityKind, String, Option<Uuid>) {
    use model::deadline_proposals::{Kind, Role};
    let setting = draft.hearing_setting_role();
    let kind = if setting.is_some() {
        AuthorityKind::CourtSetting
    } else {
        draft
            .calculation
            .as_ref()
            .map_or(AuthorityKind::CourtOrder, |rule| rule.authority_kind)
    };
    let authority = setting
        .and_then(Role::hearing_setting_label)
        .map_or_else(|| citations.join("; "), str::to_owned);
    let source_role = match draft.kind {
        Kind::SignedOrder => Some(Role::SignedOrder),
        Kind::Calculated => Some(Role::Trigger),
        Kind::CourtSetting => setting.filter(|role| *role != Role::ClerkConfirmation),
        Kind::Reported => None,
    };
    let source_document_id = draft
        .evidence
        .iter()
        .find(|e| Some(e.role) == source_role)
        .map(|e| e.id);
    (kind, authority, source_document_id)
}

/// Persist the reviewed revision using the same normalization, identity, lifecycle and
/// calendar sequence rules as an ordinary Deadline command. Its caller commits the receipt.
pub(crate) async fn publish_reviewed(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    proposal: &model::deadline_proposals::Proposal,
    citations: &[String],
    reviewer: Option<Uuid>,
) -> Result<Deadline, DeadlineError> {
    use crate::postgres::matter::MatterAuthorityError as PgError;
    let draft = &proposal.draft;
    let (due_at, due_on) = draft
        .reviewed_due()
        .and_then(Due::into_fields)
        .map_err(|e| DeadlineError::Invalid(e.into()))?;
    let previous: Option<Deadline> = if let Some(target) = proposal.deadline_id {
        let json = sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT to_jsonb(d) FROM project_deadlines d WHERE id=$1 AND project_id=$2 FOR UPDATE",
        )
        .bind(target)
        .bind(proposal.project_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(PgError::from)?
        .ok_or(DeadlineError::NotFound)?;
        Some(serde_json::from_value(json).map_err(PgError::from)?)
    } else {
        None
    };
    let prior = previous.as_ref();
    if prior.is_some_and(|d| d.status != STATUS_OPEN) {
        return Err(DeadlineError::Invalid(
            "only an open Deadline can be amended".into(),
        ));
    }
    let category =
        draft
            .category
            .unwrap_or(if draft.calendar_role == Some(CalendarRole::Hearing) {
                Category::Hearing
            } else {
                Category::Court
            });
    let category_text = category.to_string();
    let role = draft
        .calendar_role
        .unwrap_or_else(|| {
            if category.is_appearance() {
                CalendarRole::Hearing
            } else if prior.is_some_and(|row| row.calendar_role == "opponent") {
                CalendarRole::Opponent
            } else {
                CalendarRole::Firm
            }
        })
        .to_string();
    let (kind, authority, source_document_id) = reviewed_source(draft, citations);
    let normalized = normalize(&DeadlineInput {
        due_at: &due_at,
        due_on: due_on.as_ref(),
        hearing: draft.hearing.as_ref(),
        effort_minutes: None,
        filing: prior.and_then(|row| row.filing.as_ref()),
        title: Some(&draft.title),
        description: prior.and_then(|d| d.description.as_deref()),
        source: prior.map_or("lawyer", |d| d.source.as_str()),
        authority_kind: &kind.to_string(),
        authority: &authority,
        calendar_role: &role,
        category: Some(&category_text),
        client_lead_days: prior.and_then(|d| d.client_lead_days),
        internal_lead_days: prior.and_then(|d| d.internal_lead_days),
        replay_key: prior.and_then(|d| d.replay_key.as_deref()),
    })?;
    publish_reviewed_schedule(
        tx,
        proposal.project_id,
        proposal.deadline_id,
        normalized,
        prior,
        source_document_id,
        reviewer,
    )
    .await
}

#[allow(clippy::too_many_lines)]
async fn publish_reviewed_schedule(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
    target: Option<Uuid>,
    mut normalized: Normalized,
    prior: Option<&Deadline>,
    source_document_id: Option<Uuid>,
    reviewer: Option<Uuid>,
) -> Result<Deadline, DeadlineError> {
    let now = chrono::Utc::now().to_rfc3339();
    let parent_id = target.unwrap_or_else(Uuid::now_v7);
    let old_trial = prior
        .and_then(|row| row.hearing.as_ref())
        .and_then(|details| match details.appearance {
            Some(model::project_deadlines::Appearance::TrialDay { day, .. }) => day,
            _ => None,
        });
    let mut starts = vec![normalized.due_at.clone()];
    let mut cancelled = false;
    if let Some(details) = &mut normalized.hearing {
        if let Some(model::project_deadlines::Appearance::TrialDay {
            additional_starts,
            day,
            cancel,
        }) = &mut details.appearance
        {
            if day.is_some()
                || (prior.is_some() && !additional_starts.is_empty())
                || (*cancel && old_trial.is_none())
            {
                return Err(DeadlineError::Invalid(
                    "a trial revision may amend one existing day".into(),
                ));
            }
            cancelled = *cancel;
            *cancel = false;
            starts.extend(additional_starts.drain(..).map(|start| start.to_rfc3339()));
            *day = old_trial.or(Some(model::project_deadlines::TrialDay {
                series_id: parent_id,
                number: 1,
                total: u16::try_from(starts.len())
                    .map_err(|_| DeadlineError::Invalid("too many trial days".into()))?,
            }));
        } else if old_trial.is_some() {
            return Err(DeadlineError::Invalid(
                "a trial day must retain its trial category".into(),
            ));
        }
    } else if old_trial.is_some() {
        return Err(DeadlineError::Invalid(
            "a trial day must retain its trial details".into(),
        ));
    }
    let prep = normalized
        .hearing
        .as_mut()
        .and_then(|details| details.prep.take())
        .unwrap_or_default();
    let owner = prior.and_then(|d| d.owner_person_id).or(reviewer);
    let parent = crate::postgres::project_deadlines::persist_on(
        tx,
        parent_id,
        project,
        &StoredDeadline {
            normalized: &normalized,
            source_document_id,
            owner_person_id: owner,
            status: if cancelled {
                STATUS_CANCELLED
            } else {
                STATUS_OPEN
            },
            expected_status: prior.map(|d| d.status.as_str()),
            expected_updated_at: prior.map(|d| d.updated_at.as_str()),
            inserted_at: &now,
        },
        true,
    )
    .await?;
    for (index, start) in starts.into_iter().enumerate().skip(1) {
        normalized.due_at = start;
        if let Some(model::project_deadlines::Appearance::TrialDay { day: Some(day), .. }) =
            normalized
                .hearing
                .as_mut()
                .and_then(|details| details.appearance.as_mut())
        {
            day.number = u16::try_from(index + 1)
                .map_err(|_| DeadlineError::Invalid("too many trial days".into()))?;
        }
        crate::postgres::project_deadlines::persist_on(
            tx,
            Uuid::now_v7(),
            project,
            &StoredDeadline {
                normalized: &normalized,
                source_document_id,
                owner_person_id: owner,
                status: STATUS_OPEN,
                expected_status: None,
                expected_updated_at: None,
                inserted_at: &now,
            },
            true,
        )
        .await?;
    }
    if prior.is_none() {
        crate::postgres::project_deadlines::persist_preparation(tx, &parent, &prep, reviewer)
            .await?;
    }
    Ok(parent)
}

/// The civil date an update keeps. A new instant drops the stored date unless
/// one is supplied, and an appearance holds a timed slot, so it keeps none.
fn patched_due_on(existing: &Deadline, patch: &DeadlinePatch) -> Option<DueOn> {
    let appearance = model::project_deadlines::is_appearance(
        patch
            .calendar_role
            .as_deref()
            .unwrap_or(&existing.calendar_role),
        patch
            .category
            .as_ref()
            .unwrap_or(&existing.category)
            .as_deref()
            .and_then(|value| value.parse().ok()),
    );
    match (&patch.due_on, patch.due_at.is_some()) {
        (Some(day), _) => Some(day.clone()),
        (None, true) => None,
        (None, false) if appearance => None,
        (None, false) => existing.due_on.clone(),
    }
}

/// Replace the named fields and return the stored row. Status stays put.
pub async fn update(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
    patch: &DeadlinePatch,
) -> Result<Deadline, DeadlineError> {
    update_as(application_store, project_id, id, patch, false).await
}

/// A lawyer's own change, made in the deadline drawer or in Google Calendar: it takes effect at once, a court date
/// included (Waleed, 2026-12-05: lawyers keep full control). An agent's change to a court date still goes through a
/// Deadline Proposal.
///
/// # Errors
/// As [`update`].
pub async fn update_by_lawyer(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
    patch: &DeadlinePatch,
) -> Result<Deadline, DeadlineError> {
    update_as(application_store, project_id, id, patch, true).await
}

/// [`update_by_lawyer`] when `lawyer`, else [`update`].
///
/// # Errors
/// As [`update`].
pub async fn update_as(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
    patch: &DeadlinePatch,
    lawyer: bool,
) -> Result<Deadline, DeadlineError> {
    let existing = find(application_store, project_id, id)
        .await?
        .ok_or(DeadlineError::NotFound)?;
    update_existing(application_store, project_id, existing, patch, lawyer).await
}

async fn update_existing(
    application_store: &ApplicationStore,
    project_id: Uuid,
    existing: Deadline,
    patch: &DeadlinePatch,
    lawyer: bool,
) -> Result<Deadline, DeadlineError> {
    let due_on = patched_due_on(&existing, patch);
    let title = patch.title.clone().unwrap_or(existing.title);
    let description = patch.description.clone().unwrap_or(existing.description);
    let due_at = patch.due_at.clone().unwrap_or(existing.due_at);
    let authority_kind = patch
        .authority_kind
        .clone()
        .unwrap_or(existing.authority_kind);
    let authority = patch.authority.clone().unwrap_or(existing.authority);
    let source = patch.source.clone().unwrap_or(existing.source);
    let calendar_role = patch
        .calendar_role
        .clone()
        .unwrap_or(existing.calendar_role);
    let category = patch.category.clone().unwrap_or(existing.category);
    let hearing = match (&patch.hearing, existing.hearing) {
        (Some(changes), Some(current)) => Some(Hearing {
            duration_minutes: changes.duration_minutes.or(current.duration_minutes),
            // A blank place clears it.
            location: changes
                .location
                .clone()
                .or(current.location)
                .filter(|place| !place.trim().is_empty()),
            timezone: changes.timezone.or(current.timezone),
            attendance: changes.attendance.clone().or(current.attendance),
            appearance: changes.appearance.clone().or(current.appearance),
            prep: current.prep,
        }),
        (Some(changes), None) => Some(changes.clone()),
        (None, current)
            if model::project_deadlines::is_appearance(
                &calendar_role,
                category.as_deref().and_then(|value| value.parse().ok()),
            ) =>
        {
            current
        }
        (None, _) => None,
    };
    let internal_lead_days = patch
        .internal_lead_days
        .unwrap_or(existing.internal_lead_days);
    let client_lead_days = patch.client_lead_days.unwrap_or(existing.client_lead_days);
    let source_document_id = patch
        .source_document_id
        .unwrap_or(existing.source_document_id);
    let owner_person_id = patch.owner_person_id.unwrap_or(existing.owner_person_id);
    let filing = patch.filing.clone().unwrap_or(existing.filing);
    let mut normalized = normalize(&DeadlineInput {
        title: title.as_deref(),
        description: description.as_deref(),
        due_at: &due_at,
        due_on: due_on.as_ref(),
        hearing: hearing.as_ref(),
        effort_minutes: patch.effort_minutes,
        filing: filing.as_ref(),
        authority_kind: &authority_kind,
        authority: &authority,
        source: &source,
        calendar_role: &calendar_role,
        category: category.as_deref(),
        internal_lead_days,
        client_lead_days,
        replay_key: existing.replay_key.as_deref(),
    })?;
    if patch.due_at.is_some() {
        settle_all_day(application_store, project_id, &mut normalized).await?;
    }
    require_links(
        application_store,
        project_id,
        source_document_id,
        owner_person_id,
    )
    .await?;
    persist_reviewed(
        application_store,
        existing.id,
        project_id,
        &StoredDeadline {
            normalized: &normalized,
            source_document_id,
            owner_person_id,
            expected_status: Some(&existing.status),
            expected_updated_at: Some(&existing.updated_at),
            status: &existing.status,
            inserted_at: &existing.inserted_at,
        },
        lawyer,
    )
    .await
}

fn deadline_schedule(existing: &Deadline) -> Result<Normalized, DeadlineError> {
    normalize(&DeadlineInput {
        title: existing.title.as_deref(),
        description: existing.description.as_deref(),
        due_at: &existing.due_at,
        due_on: existing.due_on.as_ref(),
        hearing: existing.hearing.as_ref(),
        effort_minutes: None,
        filing: existing.filing.as_ref(),
        authority_kind: &existing.authority_kind,
        authority: &existing.authority,
        source: &existing.source,
        calendar_role: &existing.calendar_role,
        category: existing.category.as_deref(),
        internal_lead_days: existing.internal_lead_days,
        client_lead_days: existing.client_lead_days,
        replay_key: existing.replay_key.as_deref(),
    })
}

struct CompletionAudit<'a> {
    revision: &'a str,
    actor: Uuid,
    source: &'static str,
    verification: Option<serde_json::Value>,
}

async fn transition(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
    next: &str,
    reopen_complete: bool,
    confirm_overdue: Option<bool>,
    completion: Option<CompletionAudit<'_>>,
) -> Result<Deadline, DeadlineError> {
    let existing = find(application_store, project_id, id)
        .await?
        .ok_or(DeadlineError::NotFound)?;
    if let Some(audit) = &completion {
        if existing.updated_at != audit.revision || existing.status != STATUS_OPEN {
            return Err(DeadlineError::Conflict);
        }
    }
    let allowed = existing.status == next
        || (existing.status == STATUS_OPEN && next != STATUS_OPEN)
        || (existing.status == STATUS_CANCELLED && next == STATUS_OPEN)
        || (reopen_complete && existing.status == STATUS_COMPLETE && next == STATUS_OPEN);
    if !allowed {
        return Err(DeadlineError::Invalid(format!(
            "cannot move a {} deadline to {next}",
            existing.status
        )));
    }
    if existing.status == next {
        return Ok(existing);
    }
    if let Some(confirmed) = confirm_overdue {
        if !existing
            .due_at
            .parse::<DateTime<FixedOffset>>()
            .is_ok_and(|due| due < Utc::now())
        {
            return Err(DeadlineError::Invalid("the Deadline is not overdue".into()));
        }
        if matches!(
            existing.authority_kind.as_str(),
            "court_order" | "court_setting" | "contract"
        ) && !confirmed
        {
            return Err(DeadlineError::Invalid(
                "confirm the court or contract Deadline before changing its status".into(),
            ));
        }
    }
    let normalized = deadline_schedule(&existing)?;
    let stored = StoredDeadline {
        normalized: &normalized,
        source_document_id: existing.source_document_id,
        owner_person_id: existing.owner_person_id,
        expected_status: Some(&existing.status),
        expected_updated_at: Some(&existing.updated_at),
        status: next,
        inserted_at: &existing.inserted_at,
    };
    if let Some(audit) = completion {
        return persist_audited_completion(project_id, id, &stored, audit).await;
    }
    persist(application_store, id, project_id, &stored).await
}

async fn persist_audited_completion(
    project_id: Uuid,
    id: Uuid,
    stored: &StoredDeadline<'_>,
    audit: CompletionAudit<'_>,
) -> Result<Deadline, DeadlineError> {
    use crate::postgres::{matter::MatterAuthorityError as PgError, project_deadlines::persist_on};
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    let mut tx = pg.pool().begin().await.map_err(PgError::from)?;
    sqlx::query("SELECT set_config('navigator.actor', $1, true), set_config('navigator.change_source', $2, true)")
        .bind(audit.actor.to_string())
        .bind(audit.source)
        .execute(&mut *tx)
        .await
        .map_err(PgError::from)?;
    let deadline = persist_on(&mut tx, id, project_id, stored, false).await?;
    if let Some(verification) = audit.verification {
        sqlx::query(
            "UPDATE project_deadline_events SET after_state = after_state || $2 \
            WHERE id = (SELECT id FROM project_deadline_events WHERE deadline_id = $1 \
                ORDER BY occurred_at DESC, id DESC LIMIT 1)",
        )
        .bind(id)
        .bind(serde_json::json!({"verification":verification}))
        .execute(&mut *tx)
        .await
        .map_err(PgError::from)?;
    }
    tx.commit().await.map_err(PgError::from)?;
    Ok(deadline)
}

/// Completed Deadlines in the caller's admitted Projects, grouped by UTC ISO week.
/// Older completions with no verified timestamp form a separate group.
pub async fn completion_weeks(
    pg: &crate::postgres::PostgresDb,
    projects: &[Uuid],
) -> Result<Vec<(Option<String>, i64)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT to_char(completed_at AT TIME ZONE 'UTC', 'IYYY \"W\"IW') AS week, COUNT(*)
         FROM project_deadlines WHERE status='complete' AND project_id=ANY($1)
         GROUP BY week ORDER BY week NULLS LAST",
    )
    .bind(projects)
    .fetch_all(pg.pool())
    .await
}

pub async fn complete(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
) -> Result<Deadline, DeadlineError> {
    transition(
        application_store,
        project_id,
        id,
        STATUS_COMPLETE,
        false,
        None,
        None,
    )
    .await
}

/// Complete an open Deadline at the revision shown in its Slack reminder, recording the actor in the same write.
pub async fn complete_from_slack(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
    revision: &str,
    actor: Uuid,
) -> Result<Deadline, DeadlineError> {
    transition(
        application_store,
        project_id,
        id,
        STATUS_COMPLETE,
        false,
        None,
        Some(CompletionAudit {
            revision,
            actor,
            source: "slack",
            verification: None,
        }),
    )
    .await
}

/// Complete an overdue Deadline from explicit connector evidence. Protected
/// authorities still require the existing lawyer confirmation path.
pub async fn complete_verified_overdue(
    db: &ApplicationStore,
    project: Uuid,
    id: Uuid,
    actor: Uuid,
    note: &str,
    document_id: Option<Uuid>,
) -> Result<Deadline, DeadlineError> {
    let existing = find(db, project, id)
        .await?
        .ok_or(DeadlineError::NotFound)?;
    let note = note.trim();
    if note.is_empty() || note.len() > 2000 {
        return Err(DeadlineError::Invalid("supply a verification note".into()));
    }
    if existing.status == STATUS_COMPLETE {
        return Ok(existing);
    }
    if let Some(document_id) = document_id {
        let asset = crate::assets::find_by_id(db, document_id)
            .await
            .map_err(|_| {
                DeadlineError::Invalid("evidence document could not be verified".into())
            })?;
        if !asset
            .is_some_and(|asset| asset.project_id == Some(project) && asset.deleted_at.is_none())
        {
            return Err(DeadlineError::Invalid(
                "evidence document is outside the Project".into(),
            ));
        }
    }
    let result = transition(
        db,
        project,
        id,
        STATUS_COMPLETE,
        false,
        Some(false),
        Some(CompletionAudit {
            revision: &existing.updated_at,
            actor,
            source: "mcp",
            verification: Some(serde_json::json!({"note":note,"document_id":document_id})),
        }),
    )
    .await;
    if matches!(&result, Err(DeadlineError::Conflict)) {
        if let Some(row) = find(db, project, id)
            .await?
            .filter(|row| row.status == STATUS_COMPLETE)
        {
            return Ok(row);
        }
    }
    result
}

pub async fn cancel(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
) -> Result<Deadline, DeadlineError> {
    transition(
        application_store,
        project_id,
        id,
        STATUS_CANCELLED,
        false,
        None,
        None,
    )
    .await
}

/// Complete or cancel an overdue Deadline with the report's confirmation guard.
pub async fn triage_overdue(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
    cancel: bool,
    confirmed: bool,
) -> Result<Deadline, DeadlineError> {
    let next = if cancel {
        STATUS_CANCELLED
    } else {
        STATUS_COMPLETE
    };
    transition(
        application_store,
        project_id,
        id,
        next,
        false,
        Some(confirmed),
        None,
    )
    .await
}

/// Complete an open court-filing Deadline with the accepted E-Filing Transaction that satisfied it, before, on or
/// after its due date. The due date, court zone and authority stay as stored, and the completion time is recorded
/// apart from the filing reference. A court-order, court-setting or contract Deadline still needs `confirmed`. Naming
/// the same filing again returns the stored row.
///
/// # Errors
/// [`DeadlineError::Invalid`] when the Deadline tracks no court filing, is not open, or the transaction is not an
/// accepted lead or filing on this Project.
pub async fn complete_with_filing(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
    transaction_id: &str,
    confirmed: bool,
) -> Result<Deadline, DeadlineError> {
    use crate::efiling_transactions::{self as efiling, EfilingError};
    use crate::postgres::matter::MatterAuthorityError as PgError;
    let invalid = |message: String| DeadlineError::Invalid(message);
    let existing = find(application_store, project_id, id)
        .await?
        .ok_or(DeadlineError::NotFound)?;
    let filing = efiling::find(application_store, project_id, transaction_id.trim())
        .await
        .map_err(|error| match error {
            EfilingError::Postgres(error) => DeadlineError::Postgres(error),
            other => invalid(other.to_string()),
        })?
        .filter(|row| row.status == efiling::STATUS_ACCEPTED && !row.is_envelope())
        .ok_or_else(|| invalid("name an accepted e-filing recorded on this Project".into()))?;
    if existing.status == STATUS_COMPLETE && existing.satisfied_by_efiling_id == Some(filing.id) {
        return Ok(existing);
    }
    if existing.status != STATUS_OPEN {
        return Err(invalid(format!(
            "cannot complete a {} deadline with a filing",
            existing.status
        )));
    }
    if existing.filing.is_none() {
        return Err(invalid(
            "only a court-filing Deadline is completed by a filing".into(),
        ));
    }
    if matches!(
        existing.authority_kind.as_str(),
        "court_order" | "court_setting" | "contract"
    ) && !confirmed
    {
        return Err(invalid(
            "confirm the court or contract Deadline before changing its status".into(),
        ));
    }
    let normalized = deadline_schedule(&existing)?;
    let stored = StoredDeadline {
        normalized: &normalized,
        source_document_id: existing.source_document_id,
        owner_person_id: existing.owner_person_id,
        expected_status: Some(&existing.status),
        expected_updated_at: Some(&existing.updated_at),
        status: STATUS_COMPLETE,
        inserted_at: &existing.inserted_at,
    };
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    let mut tx = pg.pool().begin().await.map_err(PgError::from)?;
    crate::postgres::project_deadlines::persist_on(&mut tx, id, project_id, &stored, false).await?;
    let row: serde_json::Value = sqlx::query_scalar(
        "UPDATE project_deadlines d SET satisfied_by_efiling_id = $1 WHERE id = $2 AND project_id = $3
         RETURNING to_jsonb(d)",
    )
    .bind(filing.id)
    .bind(id)
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(PgError::from)?;
    tx.commit().await.map_err(PgError::from)?;
    Ok(serde_json::from_value(row).map_err(PgError::from)?)
}

#[derive(Clone, Copy, Debug)]
pub enum DeferralTarget {
    Date(chrono::NaiveDate),
    AfterDays(u64),
}

#[derive(Serialize)]
pub struct DeferralPlan {
    pub target_due_on: chrono::NaiveDate,
    pub target_due_at: DateTime<FixedOffset>,
    pub already_applied: bool,
    pub requires_court_review: bool,
    pub confirmation_needed: bool,
}

async fn deferral_plan(
    application_store: &ApplicationStore,
    existing: &Deadline,
    expected_due: DateTime<FixedOffset>,
    target: DeferralTarget,
    now: DateTime<Utc>,
) -> Result<(DeferralPlan, Option<DueOn>), DeadlineError> {
    use chrono::TimeZone;
    let invalid = |message: &str| DeadlineError::Invalid(message.into());
    if existing.status != STATUS_OPEN {
        return Err(invalid("only an open Deadline can be deferred"));
    }
    let current = DateTime::parse_from_rfc3339(&existing.due_at)
        .map_err(|_| invalid("the stored due time is unreadable"))?;
    let zone = if let Some(due) = &existing.due_on {
        due.timezone
    } else {
        let project = crate::projects::find_by_id(application_store, existing.project_id)
            .await?
            .ok_or(DeadlineError::NotFound)?;
        crate::projects::calendar_timezone(application_store, &project).await?
    };
    let current_local = current.with_timezone(&zone);
    let date = match target {
        DeferralTarget::Date(date) => date,
        DeferralTarget::AfterDays(days) if days > 0 => now
            .with_timezone(&zone)
            .date_naive()
            .checked_add_days(chrono::Days::new(days))
            .ok_or_else(|| invalid("the deferred date is out of range"))?,
        DeferralTarget::AfterDays(_) => return Err(invalid("use a positive number of days")),
    };
    let already_applied = existing
        .due_on
        .as_ref()
        .map_or_else(|| current_local.date_naive(), |day| day.date)
        == date;
    let requires_court_review = model::project_deadlines::requires_court_review(
        &existing.calendar_role,
        &existing.authority_kind,
        existing.category.as_deref(),
    );
    let confirmation_needed =
        !already_applied && (requires_court_review || existing.authority_kind == "contract");
    if already_applied {
        return Ok((
            DeferralPlan {
                target_due_on: date,
                target_due_at: current,
                already_applied,
                requires_court_review,
                confirmation_needed,
            },
            None,
        ));
    }
    if current != expected_due {
        return Err(DeadlineError::Conflict);
    }
    if current >= now {
        return Err(invalid("the Deadline is not overdue"));
    }
    let civil = existing.due_on.clone().map(|mut due| {
        due.date = date;
        due
    });
    let next = if let Some(day) = &civil {
        day.instant().map_err(invalid)?
    } else {
        zone.from_local_datetime(&date.and_time(current_local.time()))
            .single()
            .ok_or_else(|| invalid("the clock changes on that date; choose an explicit time"))?
            .fixed_offset()
    };
    if next <= now {
        return Err(invalid("the deferred date must still be ahead"));
    }
    Ok((
        DeferralPlan {
            target_due_on: date,
            target_due_at: next,
            already_applied,
            requires_court_review,
            confirmation_needed,
        },
        civil,
    ))
}

/// Preview the date in its Project zone without changing a Deadline or its Calendar.
pub async fn preview_deferral(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
    expected_due: DateTime<FixedOffset>,
    target: DeferralTarget,
) -> Result<DeferralPlan, DeadlineError> {
    let existing = find(application_store, project_id, id)
        .await?
        .ok_or(DeadlineError::NotFound)?;
    deferral_plan(
        application_store,
        &existing,
        expected_due,
        target,
        Utc::now(),
    )
    .await
    .map(|(plan, _)| plan)
}

/// Move an overdue Deadline against the expected date, as the lawyer's own change. A court or contract date needs the
/// lawyer's confirmation.
pub async fn defer_overdue(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
    expected_due: DateTime<FixedOffset>,
    date: chrono::NaiveDate,
    confirmed: bool,
) -> Result<Deadline, DeadlineError> {
    let existing = find(application_store, project_id, id)
        .await?
        .ok_or(DeadlineError::NotFound)?;
    let (plan, due_on) = deferral_plan(
        application_store,
        &existing,
        expected_due,
        DeferralTarget::Date(date),
        Utc::now(),
    )
    .await?;
    if plan.already_applied {
        return Ok(existing);
    }
    if plan.confirmation_needed && !confirmed {
        return Err(DeadlineError::Invalid(
            "confirm before moving a court or contract Deadline".into(),
        ));
    }
    update_existing(
        application_store,
        project_id,
        existing,
        &DeadlinePatch {
            due_at: Some(plan.target_due_at.to_rfc3339()),
            due_on,
            ..DeadlinePatch::default()
        },
        true,
    )
    .await
}

/// Restore the same cancelled row to open. Open rows are unchanged; complete
/// rows cannot be reopened.
pub async fn reopen(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
) -> Result<Deadline, DeadlineError> {
    // A lawyer reopens a completed deadline as freely as a cancelled one (Waleed, 2026-12-05: lawyers keep full
    // control); `project_deadline_events` keeps the completion and the reopening in the deadline's history.
    transition(
        application_store,
        project_id,
        id,
        STATUS_OPEN,
        true,
        None,
        None,
    )
    .await
}

/// Undo a check-off: reopen a Deadline completed within the last
/// [`crate::tasks::UNDO_MINUTES`]: the check-off toast's Undo. After that window the toast is gone and
/// [`reopen`] is the lawyer's way back; an open row is returned unchanged.
pub async fn undo_complete(
    application_store: &ApplicationStore,
    project_id: Uuid,
    id: Uuid,
) -> Result<Deadline, DeadlineError> {
    let pg = crate::postgres::matter::authority_for("project_deadlines").await?;
    let recent: Option<Option<bool>> = sqlx::query_scalar(
        "SELECT completed_at > statement_timestamp() - make_interval(mins => $3::int) \
         FROM project_deadlines WHERE id=$1 AND project_id=$2 AND status='complete'",
    )
    .bind(id)
    .bind(project_id)
    .bind(i32::try_from(crate::tasks::UNDO_MINUTES).unwrap_or(5))
    .fetch_optional(pg.pool())
    .await
    .map_err(crate::postgres::matter::MatterAuthorityError::Query)?;
    // A completion with no recorded instant predates the window and is final too.
    match recent {
        Some(Some(true)) => {
            transition(
                application_store,
                project_id,
                id,
                STATUS_OPEN,
                true,
                None,
                None,
            )
            .await
        }
        Some(_) => Err(DeadlineError::Invalid(
            "a check-off can be undone only in the first five minutes".into(),
        )),
        None => find(application_store, project_id, id)
            .await?
            .ok_or(DeadlineError::NotFound),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{create as create_project, NewProject};
    use crate::test_support::{self};

    fn sample(project_id: Uuid) -> NewDeadline {
        NewDeadline {
            project_id,
            title: None,
            description: None,
            hearing: None,
            effort_minutes: None,
            filing: None,
            due_on: None,
            due_at: "2026-11-02T17:00:00-08:00".into(),
            authority_kind: "statute".into(),
            authority: "15 U.S.C. § 1681i(a)(1)".into(),
            source: "lawyer".into(),
            source_document_id: None,
            owner_person_id: None,
            calendar_role: "firm".into(),
            category: Some("court".into()),
            internal_lead_days: Some(14),
            client_lead_days: Some(7),
            replay_key: None,
        }
    }

    async fn pg_project(application_store: &ApplicationStore) -> Uuid {
        test_support::seed_compiled_brands_postgres(application_store).await;
        let entity_id = test_support::seed_entity(application_store).await;
        create_project(
            application_store,
            &NewProject {
                code: format!("deadline-{}", Uuid::now_v7()),
                name: "Deadline matter".into(),
                status: "open".into(),
                entity_id,
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .id
    }

    // Select the embedded Source for the same application commands used by callers.

    async fn pg_create(
        db: &ApplicationStore,
        input: &NewDeadline,
    ) -> Result<Deadline, DeadlineError> {
        super::create(db, input).await
    }

    async fn pg_update(
        db: &ApplicationStore,
        project: Uuid,
        id: Uuid,
        patch: &DeadlinePatch,
    ) -> Result<Deadline, DeadlineError> {
        super::update(db, project, id, patch).await
    }

    async fn pg_find(
        db: &ApplicationStore,
        project: Uuid,
        id: Uuid,
    ) -> Result<Option<Deadline>, DeadlineError> {
        super::find(db, project, id).await
    }

    async fn pg_list(db: &ApplicationStore, project: Uuid) -> Result<Vec<Deadline>, DeadlineError> {
        super::list(db, project).await
    }

    #[tokio::test]
    async fn a_filing_record_reads_back_and_clears() {
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let project = pg_project(&db).await;
            let mut input = sample(project);
            input.filing = Some(FilingRecord {
                efiling_system: "efilenv".into(),
                filing_code: Some(" MOT ".into()),
                court_skill: Some("clark-county-nv-efiling".into()),
            });
            let row = pg_create(&db, &input).await.unwrap();
            let stored = pg_find(&db, project, row.id).await.unwrap().unwrap();
            assert_eq!(stored.filing.unwrap().filing_code.as_deref(), Some("MOT"));
            input.filing = Some(FilingRecord {
                efiling_system: "pacer".into(),
                filing_code: None,
                court_skill: None,
            });
            let refused = pg_create(&db, &input).await.unwrap_err();
            assert!(refused.to_string().contains("efilenv"), "{refused}");
            let cleared = pg_update(
                &db,
                project,
                row.id,
                &DeadlinePatch {
                    filing: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(cleared.filing, None);
        })
        .await;
    }

    /// A synthetic Deadline due at `due_at`, owed as an eFileNV filing when `filing`.
    fn filing_due(project: Uuid, due_at: &str, kind: &str, filing: bool) -> NewDeadline {
        NewDeadline {
            due_at: due_at.into(),
            authority_kind: kind.into(),
            filing: filing.then(|| FilingRecord {
                efiling_system: "efilenv".into(),
                filing_code: Some("RPLY".into()),
                court_skill: Some("clark-county-nv-efiling".into()),
            }),
            ..sample(project)
        }
    }

    /// A synthetic lead under envelope 4242.
    fn envelope_lead(
        project: Uuid,
        filing: &str,
        status: &str,
    ) -> crate::efiling_transactions::EfilingReport {
        crate::efiling_transactions::EfilingReport {
            project_id: project,
            transaction_id: crate::efiling_transactions::lead_transaction_id("4242", filing)
                .unwrap(),
            status: status.into(),
            envelope: Some("4242".into()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn an_accepted_filing_completes_filing_deadlines_before_they_are_due() {
        use crate::efiling_transactions as efiling;
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let project = pg_project(&db).await;
            let due =
                |due_at: &str, kind: &str, filing: bool| filing_due(project, due_at, kind, filing);
            let future = "2030-06-03T17:00:00-07:00";
            let opposition = pg_create(&db, &due(future, "statute", true)).await.unwrap();
            let countermotion = pg_create(&db, &due(future, "court_order", true))
                .await
                .unwrap();
            let overdue = pg_create(&db, &due("2026-11-02T17:00:00-08:00", "statute", true))
                .await
                .unwrap();
            let unfiled = pg_create(&db, &due(future, "statute", false))
                .await
                .unwrap();
            let lead = |filing: &str, status: &str| envelope_lead(project, filing, status);
            let accepted = efiling::record(&db, &lead("F-1", "accepted"))
                .await
                .unwrap();
            efiling::record(&db, &lead("F-2", "rejected"))
                .await
                .unwrap();
            for (deadline, filing) in [
                (opposition.id, "4242:F-2"),
                (opposition.id, "4242"),
                (unfiled.id, "4242:F-1"),
            ] {
                assert!(complete_with_filing(&db, project, deadline, filing, false)
                    .await
                    .is_err());
            }

            let done = complete_with_filing(&db, project, opposition.id, "4242:F-1", false)
                .await
                .unwrap();
            assert_eq!(
                (done.status.as_str(), done.satisfied_by_efiling_id),
                (STATUS_COMPLETE, Some(accepted.id))
            );
            assert_eq!(
                (
                    &done.due_at,
                    &done.due_on,
                    &done.authority,
                    &done.authority_kind
                ),
                (
                    &opposition.due_at,
                    &opposition.due_on,
                    &opposition.authority,
                    &opposition.authority_kind
                )
            );
            let replay = complete_with_filing(&db, project, opposition.id, "4242:F-1", false)
                .await
                .unwrap();
            assert_eq!(replay.updated_at, done.updated_at);

            assert!(
                complete_with_filing(&db, project, countermotion.id, "4242:F-1", false)
                    .await
                    .is_err()
            );
            let combined = complete_with_filing(&db, project, countermotion.id, "4242:F-1", true)
                .await
                .unwrap();
            assert_eq!(combined.satisfied_by_efiling_id, Some(accepted.id));
            let late = complete_with_filing(&db, project, overdue.id, "4242:F-1", false)
                .await
                .unwrap();
            assert_eq!(late.status, STATUS_COMPLETE);

            let pg = crate::postgres::matter::authority_for("project_deadlines")
                .await
                .unwrap();
            let completed: bool = sqlx::query_scalar(
                "SELECT completed_at IS NOT NULL FROM project_deadlines WHERE id = $1",
            )
            .bind(opposition.id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert!(completed);
            let reopened = undo_complete(&db, project, opposition.id).await.unwrap();
            assert_eq!(
                (reopened.status.as_str(), reopened.satisfied_by_efiling_id),
                (STATUS_OPEN, None)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn connector_completion_keeps_one_verified_deadline_event() {
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let project = pg_project(&db).await;
            let deadline = pg_create(&db, &sample(project)).await.unwrap();
            let actor = Uuid::new_v4();
            let note = "Verified against the synthetic filing receipt";
            let complete =
                || complete_verified_overdue(&db, project, deadline.id, actor, note, None);
            let (first, retry) = tokio::join!(complete(), complete());
            assert_eq!(first.unwrap().status, STATUS_COMPLETE);
            assert_eq!(retry.unwrap().status, STATUS_COMPLETE);
            let history = history(&db, deadline.id).await.unwrap();
            let verified: Vec<_> = history
                .iter()
                .filter(|event| event.verification.is_some())
                .collect();
            assert_eq!(verified.len(), 1);
            assert_eq!(verified[0].actor_person_id, Some(actor));
            assert_eq!(verified[0].verification.as_ref().unwrap()["note"], note);
            assert!(
                complete_verified_overdue(&db, Uuid::new_v4(), deadline.id, actor, note, None)
                    .await
                    .is_err()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn effort_round_trips_and_overlapping_appearance_buffers_are_refused() {
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let project = pg_project(&db).await;
            let mut filing = sample(project);
            filing.category = Some("court".into());
            let filing = pg_create(&db, &filing).await.unwrap();
            assert_eq!(filing.effort_minutes, 360);
            let no_work = pg_update(
                &db,
                project,
                filing.id,
                &DeadlinePatch {
                    effort_minutes: Some(0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(no_work.effort_minutes, 0);

            let mut call = sample(project);
            call.authority_kind = "internal".into();
            call.category = Some("call".into());
            call.title = Some("Synthetic first call".into());
            call.due_at = "2028-07-12T10:00:00-07:00".into();
            pg_create(&db, &call).await.unwrap();
            call.title = Some("Synthetic second call".into());
            call.due_at = "2028-07-12T11:15:00-07:00".into();
            let error = pg_create(&db, &call).await.unwrap_err();
            assert!(error.to_string().contains("Synthetic first call"));
            call.due_at = "2028-07-12T11:30:00-07:00".into();
            pg_create(&db, &call).await.unwrap();
        })
        .await;
    }

    /// Undo reopens a fresh completion of `id`, and only a fresh one; `id` ends complete.
    async fn assert_undo_window(
        application_store: &ApplicationStore,
        pg: &crate::postgres::PostgresDb,
        project_id: Uuid,
        id: Uuid,
    ) {
        let undone = undo_complete(application_store, project_id, id)
            .await
            .unwrap();
        assert_eq!(undone.status, STATUS_OPEN);
        complete(application_store, project_id, id).await.unwrap();
        sqlx::query(
        "UPDATE project_deadlines SET completed_at=completed_at - interval '10 minutes' WHERE id=$1",
    )
    .bind(id)
    .execute(pg.pool())
    .await
    .unwrap();
        assert!(undo_complete(application_store, project_id, id)
            .await
            .is_err());
    }

    /// Every change a lawyer sees is kept, a delete included (Waleed, 2026-12-05).
    #[tokio::test]
    async fn a_deadline_keeps_its_history_through_a_delete() {
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let project_id = pg_project(&db).await;
            let created = pg_create(&db, &sample(project_id)).await.unwrap();
            pg_update(
                &db,
                project_id,
                created.id,
                &DeadlinePatch {
                    due_at: Some("2026-12-01T00:00:00Z".into()),
                    title: Some(Some("Reply brief".into())),
                    effort_minutes: Some(390),
                    ..DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            // A write that changes nothing a lawyer sees records nothing.
            pg_update(&db, project_id, created.id, &DeadlinePatch::default())
                .await
                .unwrap();
            cancel(&db, project_id, created.id).await.unwrap();
            // The portal names the lawyer on the event their write just recorded, and only that one.
            let lawyer = Uuid::new_v4();
            stamp_latest_event(&db, created.id, lawyer, "navigator")
                .await
                .unwrap();
            let events = history(&db, created.id).await.unwrap();
            let actors: Vec<_> = events.iter().map(|event| event.actor_person_id).collect();
            assert_eq!(actors, [None, None, Some(lawyer)]);
            let changes: Vec<_> = events.into_iter().map(|event| event.changes).collect();
            assert_eq!(
                changes,
                [
                    vec!["Created".to_string()],
                    vec![
                        "Date changed".into(),
                        "Title changed".into(),
                        "Effort changed".into()
                    ],
                    vec!["Deleted".into()],
                ]
            );
        })
        .await;
    }

    #[test]
    fn a_new_authority_reads_as_an_authority_change() {
        assert_eq!(
            describe_change(
                Some(&serde_json::json!({"authority_kind": "internal", "authority": ""})),
                &serde_json::json!({"authority_kind": "court_order", "authority": "Order"}),
            ),
            ["Authority changed"]
        );
    }

    /// Stretching an appearance on the calendar reads as a new length, not a new date.
    #[test]
    fn a_resized_appearance_reads_as_a_length_change() {
        let state = |due_at: &str, minutes: u32, location: &str| {
            serde_json::json!({
                "due_at": due_at,
                "hearing": {"duration_minutes": minutes, "location": location},
            })
        };
        let before = state("2026-09-17T17:00:00Z", 90, "Room 1");
        assert_eq!(
            describe_change(Some(&before), &state("2026-09-17T17:00:00Z", 120, "Room 1")),
            ["Length changed"]
        );
        assert_eq!(
            describe_change(Some(&before), &state("2026-09-18T17:00:00Z", 90, "Room 1")),
            ["Date changed"]
        );
        assert_eq!(
            describe_change(Some(&before), &state("2026-09-17T17:00:00Z", 90, "Room 2")),
            ["Court date details changed"]
        );
        // The first stretch of an appearance that had no details writes blank ones beside its length.
        assert_eq!(
            describe_change(
                Some(&serde_json::json!({"due_at": "2026-09-17T17:00:00Z", "hearing": null})),
                &serde_json::json!({
                    "due_at": "2026-09-17T17:00:00Z",
                    "hearing": {"duration_minutes": 120, "location": null, "judge": null},
                }),
            ),
            ["Length changed"]
        );
    }

    #[tokio::test]
    async fn create_list_update_and_complete_round_trip() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let created = pg_create(&application_store, &sample(project_id))
                .await
                .unwrap();
            assert_eq!(created.status, STATUS_OPEN);
            assert_eq!(
                DateTime::parse_from_rfc3339(&created.due_at).unwrap(),
                DateTime::parse_from_rfc3339("2026-11-02T17:00:00-08:00").unwrap()
            );
            assert_eq!(created.calendar_role, "firm");
            let listed = pg_list(&application_store, project_id).await.unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].id, created.id);
            let updated = pg_update(
                &application_store,
                project_id,
                created.id,
                &DeadlinePatch {
                    calendar_role: Some("opponent".into()),
                    due_at: Some("2026-12-01T00:00:00Z".into()),
                    ..DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(updated.calendar_role, "opponent");
            assert_eq!(updated.status, STATUS_OPEN);
            assert_eq!(updated.id, created.id);
            let completed = complete(&application_store, project_id, created.id)
                .await
                .unwrap();
            assert_eq!(completed.status, STATUS_COMPLETE);
            assert_eq!(
                pg_list(&application_store, project_id).await.unwrap()[0].status,
                STATUS_COMPLETE
            );
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let known = completion_weeks(&pg, &[project_id]).await.unwrap();
            assert_eq!(known.len(), 1);
            assert!(known[0].0.is_some());
            assert_eq!(known[0].1, 1);
            let first: chrono::DateTime<chrono::Utc> =
                sqlx::query_scalar("SELECT completed_at FROM project_deadlines WHERE id=$1")
                    .bind(created.id)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            update(
                &application_store,
                project_id,
                created.id,
                &DeadlinePatch {
                    title: Some(Some("Edited after completion".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let after_edit: chrono::DateTime<chrono::Utc> =
                sqlx::query_scalar("SELECT completed_at FROM project_deadlines WHERE id=$1")
                    .bind(created.id)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            assert_eq!(first, after_edit);
            assert!(completion_weeks(&pg, &[Uuid::new_v4()])
                .await
                .unwrap()
                .is_empty());
            assert_undo_window(&application_store, &pg, project_id, created.id).await;
            sqlx::query("UPDATE project_deadlines SET completed_at=NULL WHERE id=$1")
                .bind(created.id)
                .execute(pg.pool())
                .await
                .unwrap();
            assert_eq!(
                completion_weeks(&pg, &[project_id]).await.unwrap(),
                vec![(None, 1)]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_create_without_a_settleable_category_is_refused() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.category = None;
            let error = pg_create(&application_store, &input).await.unwrap_err();
            assert!(matches!(error, DeadlineError::Invalid(_)), "{error}");
            assert!(error.to_string().contains("category"), "{error}");
            assert!(pg_list(&application_store, project_id)
                .await
                .unwrap()
                .is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn an_unknown_category_is_refused() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.category = Some("filing".into());
            let error = pg_create(&application_store, &input).await.unwrap_err();
            assert!(matches!(error, DeadlineError::Invalid(_)), "{error}");
            assert!(
                error
                    .to_string()
                    .contains("court, hearing, discovery, internal"),
                "{error}"
            );
            // Whitespace is trimmed before the vocabulary check, and an empty
            // value means "unsettled", so the default rule answers it.
            let mut trimmed = sample(project_id);
            trimmed.calendar_role = "hearing".into();
            trimmed.category = Some("  hearing  ".into());
            assert_eq!(
                pg_create(&application_store, &trimmed)
                    .await
                    .unwrap()
                    .category,
                Some("hearing".into())
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_hearing_role_settles_a_hearing_category() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.calendar_role = "hearing".into();
            input.category = None;
            assert_eq!(
                pg_create(&application_store, &input)
                    .await
                    .unwrap()
                    .category,
                Some("hearing".into())
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_internal_authority_settles_an_internal_category() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.authority_kind = "internal".into();
            input.authority = "Firm preparation target".into();
            input.category = None;
            let internal = pg_create(&application_store, &input).await.unwrap();
            assert_eq!(internal.category.as_deref(), Some("internal"));
            let promotion = DeadlinePatch {
                category: Some(Some("court".into())),
                ..DeadlinePatch::default()
            };
            assert!(matches!(
                pg_update(&application_store, project_id, internal.id, &promotion).await,
                Err(DeadlineError::Invalid(_))
            ));
            assert_eq!(
                pg_find(&application_store, project_id, internal.id)
                    .await
                    .unwrap(),
                Some(internal)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn update_preserves_the_category_until_it_is_cleared_or_changed() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let created = pg_create(&application_store, &sample(project_id))
                .await
                .unwrap();
            // A patch that names no category leaves the stored one alone.
            let untouched = pg_update(
                &application_store,
                project_id,
                created.id,
                &DeadlinePatch::default(),
            )
            .await
            .unwrap();
            assert_eq!(untouched.category, Some("court".into()));
            let renamed = pg_update(
                &application_store,
                project_id,
                created.id,
                &DeadlinePatch {
                    category: Some(Some("discovery".into())),
                    ..DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(renamed.category, Some("discovery".into()));
            let cleared = pg_update(
                &application_store,
                project_id,
                created.id,
                &DeadlinePatch {
                    category: Some(None),
                    ..DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(cleared.category, None);
        })
        .await;
    }

    #[tokio::test]
    async fn a_historical_row_without_a_category_reads_and_updates() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let created = pg_create(&application_store, &sample(project_id)).await.unwrap();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::query(
                "UPDATE project_deadlines SET category=NULL, calendar_review_pending=false WHERE id=$1",
            )
                .bind(created.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let row = pg_find(&application_store, project_id, created.id)
                .await
                .unwrap()
                .expect("row still reads");
            assert_eq!(row.category, None);
            // A historical row still updates: an absent patch preserves its lack
            // of a category rather than inventing one.
            let untouched = pg_update(&application_store, project_id, created.id, &DeadlinePatch::default())
                .await
                .unwrap();
            assert_eq!(untouched.category, None);
            let reschedule = DeadlinePatch {
                due_at: Some("2027-02-01T12:00:00Z".into()),
                ..DeadlinePatch::default()
            };
            assert!(matches!(
                pg_update(&application_store, project_id, created.id, &reschedule).await,
                Err(DeadlineError::Invalid(_))
            ));
            assert_eq!(
                pg_find(&application_store, project_id, created.id).await.unwrap(),
                Some(untouched)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_statute_without_a_citation_is_refused() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.authority = "  ".into();
            let error = pg_create(&application_store, &input).await.unwrap_err();
            assert!(matches!(error, DeadlineError::Invalid(_)), "{error}");
            assert!(pg_list(&application_store, project_id)
                .await
                .unwrap()
                .is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_shorter_internal_lead_is_refused() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.internal_lead_days = Some(1);
            input.client_lead_days = Some(5);
            assert!(matches!(
                pg_create(&application_store, &input).await.unwrap_err(),
                DeadlineError::Invalid(_)
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn a_date_without_an_offset_is_refused() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.due_at = "2026-11-02".into();
            assert!(matches!(
                pg_create(&application_store, &input).await.unwrap_err(),
                DeadlineError::Invalid(_)
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn replay_key_updates_the_same_row() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.replay_key = Some("notice-1".into());
            let (first, second) = tokio::join!(
                pg_create(&application_store, &input),
                pg_create(&application_store, &input)
            );
            let rows = pg_list(&application_store, project_id).await.unwrap();
            assert_eq!(rows.len(), 1);
            // A transaction conflict can require one more read-back.
            assert!(first.is_ok() || second.is_ok());
            for row in [first, second].into_iter().flatten() {
                assert_eq!(row.id, rows[0].id);
            }
            input.due_at = "2026-12-15T12:00:00+00:00".into();
            let updated = pg_create(&application_store, &input).await.unwrap();
            assert_eq!(updated.id, rows[0].id);
            assert_eq!(updated.due_at, input.due_at);
            assert_eq!(
                pg_list(&application_store, project_id).await.unwrap(),
                vec![updated]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn cancelled_replay_is_refused_without_changing_the_row() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.replay_key = Some("notice-1".into());
            let created = pg_create(&application_store, &input).await.unwrap();
            let cancelled = cancel(&application_store, project_id, created.id)
                .await
                .unwrap();
            input.due_at = "2026-12-15T12:00:00Z".into();
            let error = pg_create(&application_store, &input).await.unwrap_err();
            assert!(error.to_string().contains("cancelled"), "{error}");
            assert!(error.to_string().contains("reopen"), "{error}");
            assert_eq!(
                pg_find(&application_store, project_id, created.id)
                    .await
                    .unwrap(),
                Some(cancelled)
            );
            assert_eq!(
                pg_list(&application_store, project_id).await.unwrap().len(),
                1
            );
        })
        .await;
    }

    #[tokio::test]
    async fn reopen_preserves_identity_and_fields_and_is_idempotent() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let other = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.replay_key = Some("notice-1".into());
            let created = pg_create(&application_store, &input).await.unwrap();
            let cancelled = cancel(&application_store, project_id, created.id)
                .await
                .unwrap();
            assert!(matches!(
                reopen(&application_store, other, created.id).await,
                Err(DeadlineError::NotFound)
            ));
            assert_eq!(
                pg_find(&application_store, project_id, created.id)
                    .await
                    .unwrap(),
                Some(cancelled)
            );
            let reopened = reopen(&application_store, project_id, created.id)
                .await
                .unwrap();
            let mut expected = created.clone();
            expected.updated_at = reopened.updated_at.clone();
            expected.calendar_sequence = Some(2);
            assert_eq!(reopened, expected);
            assert_eq!(
                reopen(&application_store, project_id, created.id)
                    .await
                    .unwrap(),
                reopened
            );
            input.due_at = "2026-12-15T12:00:00Z".into();
            let replayed = pg_create(&application_store, &input).await.unwrap();
            assert_eq!(replayed.id, created.id);
            assert_eq!(replayed.status, STATUS_OPEN);
            assert_eq!(replayed.due_at, input.due_at.replace('Z', "+00:00"));
            input.project_id = other;
            let foreign = pg_create(&application_store, &input).await.unwrap();
            assert_ne!(foreign.id, created.id);
            assert_eq!(
                pg_list(&application_store, project_id).await.unwrap().len(),
                1
            );
        })
        .await;
    }

    #[tokio::test]
    async fn completed_replay_keeps_status_and_a_lawyer_can_reopen() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.replay_key = Some("notice-1".into());
            let created = pg_create(&application_store, &input).await.unwrap();
            complete(&application_store, project_id, created.id)
                .await
                .unwrap();
            input.due_at = "2026-12-15T12:00:00Z".into();
            let replayed = pg_create(&application_store, &input).await.unwrap();
            assert_eq!(replayed.id, created.id);
            assert_eq!(replayed.status, STATUS_COMPLETE);
            assert_eq!(replayed.inserted_at, created.inserted_at);
            assert_eq!(replayed.due_at, input.due_at.replace('Z', "+00:00"));
            assert_eq!(
                pg_find(&application_store, project_id, created.id)
                    .await
                    .unwrap(),
                Some(replayed)
            );
            // A lawyer can still reopen it: a completion is never a lock.
            let reopened = reopen(&application_store, project_id, created.id)
                .await
                .unwrap();
            assert_eq!(reopened.status, STATUS_OPEN);
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_keeps_the_row() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let created = pg_create(&application_store, &sample(project_id))
                .await
                .unwrap();
            let cancelled = cancel(&application_store, project_id, created.id)
                .await
                .unwrap();
            assert_eq!(cancelled.status, STATUS_CANCELLED);
            assert_eq!(
                pg_list(&application_store, project_id).await.unwrap().len(),
                1
            );
            assert!(matches!(
                complete(&application_store, project_id, created.id)
                    .await
                    .unwrap_err(),
                DeadlineError::Invalid(_)
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn a_title_round_trips_updates_and_clears() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.title = Some("  Answer to the complaint ".into());
            let created = pg_create(&application_store, &input).await.unwrap();
            assert_eq!(created.title.as_deref(), Some("Answer to the complaint"));
            let renamed = pg_update(
                &application_store,
                project_id,
                created.id,
                &DeadlinePatch {
                    title: Some(Some("Reply brief".into())),
                    ..DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(renamed.title.as_deref(), Some("Reply brief"));
            let kept = complete(&application_store, project_id, created.id)
                .await
                .unwrap();
            assert_eq!(kept.title.as_deref(), Some("Reply brief"));
            let cleared = pg_update(
                &application_store,
                project_id,
                created.id,
                &DeadlinePatch {
                    title: Some(None),
                    ..DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(cleared.title, None);
        })
        .await;
    }

    #[tokio::test]
    async fn descriptions_round_trip_and_clear_without_changing_visibility() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.description = Some("  Synthetic preparation instructions  ".into());
            let created = pg_create(&application_store, &input).await.unwrap();
            assert_eq!(
                created.description.as_deref(),
                Some("Synthetic preparation instructions")
            );
            let changed = pg_update(
                &application_store,
                project_id,
                created.id,
                &DeadlinePatch {
                    description: Some(Some("Revised instructions".into())),
                    ..DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(changed.description.as_deref(), Some("Revised instructions"));
            assert_eq!(changed.client_lead_days, input.client_lead_days);
            let cleared = pg_update(
                &application_store,
                project_id,
                created.id,
                &DeadlinePatch {
                    description: Some(Some(String::new())),
                    ..DeadlinePatch::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(cleared.description, None);
        })
        .await;
    }

    #[tokio::test]
    async fn an_overlong_title_is_refused() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let mut input = sample(project_id);
            input.title = Some("x".repeat(MAX_TITLE_CHARS + 1));
            assert!(matches!(
                pg_create(&application_store, &input).await.unwrap_err(),
                DeadlineError::Invalid(_)
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn a_row_written_without_a_title_still_reads() {
        test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let project_id = pg_project(&application_store).await;
            let id = Uuid::now_v7();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::query(
                "INSERT INTO project_deadlines \
                 (id, project_id, due_at, authority_kind, authority, source, status, calendar_role, inserted_at, updated_at) \
                 VALUES ($1, $2, $3::timestamptz, 'internal', '', 'lawyer', 'open', 'firm', $4::timestamptz, $4::timestamptz)",
            )
                .bind(id)
                .bind(project_id)
                .bind("2027-04-05T12:00:00+00:00")
                .bind("2026-10-15T12:00:00Z")
                .execute(pg.pool())
                .await
                .unwrap();
            let row = pg_find(&application_store, project_id, id).await.unwrap().unwrap();
            assert_eq!(row.title, None);
            assert_eq!(row.description, None);
            assert_eq!(row.calendar_sequence, None);
            assert_eq!(pg_list(&application_store, project_id).await.unwrap().len(), 1);

        }).await;
    }

    async fn pg_insert_deadline(project_id: Uuid, due_at: &str, status: &str, title: &str) -> Uuid {
        let id = Uuid::now_v7();
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        sqlx::query(
            "INSERT INTO project_deadlines \
             (id, project_id, due_at, authority_kind, authority, source, status, calendar_role, title, inserted_at, updated_at) \
             VALUES ($1, $2, $3::timestamptz, 'internal', 'Synthetic authority', 'lawyer', $4, 'firm', $5, '2026-10-15T12:00:00Z', '2026-10-15T12:00:00Z')",
        )
        .bind(id)
        .bind(project_id)
        .bind(due_at)
        .bind(status)
        .bind(title)
        .execute(pg.pool())
        .await
        .unwrap();
        id
    }

    #[tokio::test]
    async fn the_filtered_batch_keeps_the_status_set_window_and_order() {
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let project = pg_project(&db).await;
            let early_open =
                pg_insert_deadline(project, "2028-05-01T12:00:00Z", STATUS_OPEN, "Early open")
                    .await;
            let late_open =
                pg_insert_deadline(project, "2028-05-02T12:00:00Z", STATUS_OPEN, "Late open").await;
            let early_complete = pg_insert_deadline(
                project,
                "2028-05-01T12:00:00Z",
                STATUS_COMPLETE,
                "Early complete",
            )
            .await;
            let cancelled = pg_insert_deadline(
                project,
                "2028-05-03T12:00:00Z",
                STATUS_CANCELLED,
                "Cancelled",
            )
            .await;

            // The all-status read keeps every row, ordered by due instant then id.
            let all = list_for_projects(&[project]).await.unwrap();
            assert_eq!(
                all.iter().map(|row| row.id).collect::<Vec<_>>(),
                [early_open, early_complete, late_open, cancelled]
            );

            // The open default and an explicit multi-status set.
            let open = filtered_for_projects(&[project], &BatchFilter::open_only())
                .await
                .unwrap();
            assert_eq!(
                open.iter().map(|row| row.id).collect::<Vec<_>>(),
                [early_open, late_open]
            );
            let open_and_complete = filtered_for_projects(
                &[project],
                &BatchFilter {
                    statuses: Some(vec![STATUS_OPEN.into(), STATUS_COMPLETE.into()]),
                    ..BatchFilter::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(
                open_and_complete
                    .iter()
                    .map(|row| row.id)
                    .collect::<Vec<_>>(),
                [early_open, early_complete, late_open]
            );

            // The window is half-open: a row exactly at `due_to` falls outside.
            let window = filtered_for_projects(
                &[project],
                &BatchFilter {
                    due_from: Some("2028-05-01T12:00:00Z".parse().unwrap()),
                    due_to: Some("2028-05-02T12:00:00Z".parse().unwrap()),
                    ..BatchFilter::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(
                window.iter().map(|row| row.id).collect::<Vec<_>>(),
                [early_open, early_complete]
            );
            let until_third = filtered_for_projects(
                &[project],
                &BatchFilter {
                    due_to: Some("2028-05-03T12:00:00Z".parse().unwrap()),
                    ..BatchFilter::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(
                until_third.iter().map(|row| row.id).collect::<Vec<_>>(),
                [early_open, early_complete, late_open]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_filtered_batch_reads_only_the_passed_firm_scoped_ids_and_keeps_a_legacy_matter() {
        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_home, _) =
                test_support::seed_firm_with_new_brand(&db, "synthetic-here").await;
            let (firm_away, _) =
                test_support::seed_firm_with_new_brand(&db, "synthetic-there").await;
            let here =
                test_support::seed_project_on_firm(&db, Some(firm_home), "Synthetic matter here")
                    .await;
            let there =
                test_support::seed_project_on_firm(&db, Some(firm_away), "Synthetic matter there")
                    .await;
            let legacy =
                test_support::seed_project_on_firm(&db, None, "Synthetic legacy matter").await;
            let here_row =
                pg_insert_deadline(here.id, "2028-05-02T12:00:00Z", STATUS_OPEN, "Here").await;
            let there_row =
                pg_insert_deadline(there.id, "2028-05-02T12:00:00Z", STATUS_OPEN, "There").await;
            let legacy_row =
                pg_insert_deadline(legacy.id, "2028-05-01T12:00:00Z", STATUS_OPEN, "Legacy").await;

            // The batch reads exactly the ids the Firm-scoped caller hands it,
            // including the legacy `firm_id IS NULL` matter, ordered by due
            // instant; a matter outside the passed set never appears.
            let read = filtered_for_projects(&[here.id, legacy.id], &BatchFilter::open_only())
                .await
                .unwrap();
            assert_eq!(
                read.iter().map(|row| row.id).collect::<Vec<_>>(),
                [legacy_row, here_row]
            );
            let only_here = filtered_for_projects(&[here.id], &BatchFilter::default())
                .await
                .unwrap();
            assert_eq!(
                only_here.iter().map(|row| row.id).collect::<Vec<_>>(),
                [here_row]
            );
            assert!(!only_here.iter().any(|row| row.id == there_row));
        })
        .await;
    }
}
