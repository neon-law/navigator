//! The participating lawyer's agenda, scoped before aggregating rows or counts.
use chrono::NaiveDate;
#[cfg(feature = "server")]
use chrono::{Datelike, Days};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod calendar;
mod deadlines;
mod home;
mod tasks;
pub(crate) use home::due_tag;
pub use home::MatterRow;
pub(crate) use tasks::check_off;

#[cfg(feature = "server")]
pub type CalendarProvider = std::sync::Arc<
    dyn Fn(
            Uuid,
        ) -> futures::future::BoxFuture<
            'static,
            Option<std::sync::Arc<dyn cloud::CalendarService>>,
        > + Send
        + Sync,
>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Surface {
    Home,
    Calendar,
    Deadlines,
    Tasks,
}
impl Surface {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Calendar => "Calendar",
            Self::Deadlines => "Deadlines",
            Self::Tasks => "Tasks",
        }
    }
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::Home => "/app/home",
            Self::Calendar => "/app/calendar",
            Self::Deadlines => "/app/deadlines",
            Self::Tasks => "/app/tasks",
        }
    }
}

/// Where a check-off may send the browser back to: a workspace page (Home, Calendar, Deadlines, Tasks) with its
/// filters, or a page of a matter. Anything else, including another origin, is refused, so a deadline or task checked
/// off anywhere returns to the page it was checked off on.
#[must_use]
pub fn return_path(candidate: &str) -> Option<&str> {
    let path = candidate
        .split_once('?')
        .map_or(candidate, |(path, _)| path);
    let surface = [
        Surface::Home,
        Surface::Calendar,
        Surface::Deadlines,
        Surface::Tasks,
    ]
    .iter()
    .any(|s| s.path() == path);
    let matter = path.starts_with("/app/projects/");
    ((surface || matter) && crate::local_path::is_local(candidate)).then_some(candidate)
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Entry {
    /// How the calendar may move it, and how it sits on the grid.
    #[serde(default)]
    slot: Slot,
    mine: bool,
    #[serde(default)]
    overdue: bool,
    date: Option<NaiveDate>,
    kind: String,
    #[serde(default)]
    deadline: Option<DeadlineDetails>,
    category: Option<String>,
    title: String,
    project: String,
    href: String,
    state: String,
    /// Where a task is marked done (its matter's transition form), for Home's check-off.
    #[serde(default)]
    done_href: Option<String>,
    /// The time of day, `HH:MM`, for an item that has one; all-day items have none.
    #[serde(default)]
    time: Option<String>,
    /// `time` as the lists show it, always with its zone: `10 AM PT (1 PM ET)`.
    #[serde(default)]
    when: Option<String>,
    /// Who the item belongs to: a deadline's owner or a task's assignee.
    #[serde(default)]
    owner: Option<String>,
    /// Which of the six colored kinds the item is (`store::deadline_calendar::ItemKind::slug`), the same as its
    /// Google Calendar color. Empty when not yet known; [`home::item_type`] falls back on the category.
    #[serde(default)]
    tone: String,
}

/// What the calendar needs to place an item and let a lawyer move it (Waleed, 2026-12-05: the calendar works like a
/// small Google Calendar).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Slot {
    /// `deadline:{id}` or `task:{id}` for an open item a lawyer can drag; `None` for a docket court date, a Google
    /// event or a finished item.
    item: Option<String>,
    /// Shown all day, as on Google Calendar: a dated deadline or a task.
    all_day: bool,
    /// An appearance's length in minutes, which a drag on its edge changes.
    minutes: Option<u32>,
    /// A hearing or other appearance: it always has a time.
    needs_time: bool,
    #[serde(default)]
    coverage: Option<String>,
    #[serde(default)]
    coverage_released: bool,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct DeadlineDetails {
    owner: String,
    effort_minutes: i32,
    authority: String,
    authority_kind: String,
    source_href: Option<String>,
    cutoff: String,
    awaiting_review: bool,
    #[serde(default)]
    complete_href: Option<String>,
    /// Days before the date that the firm's Slack reminder fires.
    #[serde(default)]
    internal_lead_days: Option<i64>,
    /// Days before the date that the client is told; none when the client is not.
    #[serde(default)]
    client_lead_days: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Filters {
    calendar: Option<String>,
    category: Option<String>,
    task_project: Option<String>,
    kind: Option<String>,
    /// The Tasks and Deadlines lists' `page[offset]`.
    #[serde(rename = "page[offset]")]
    offset: Option<u64>,
    range: Option<u64>,
    assignee: Option<String>,
    mode: Option<String>,
    day: Option<NaiveDate>,
    #[serde(default, deserialize_with = "optional_date")]
    due_by: Option<NaiveDate>,
    status: Option<String>,
    term: Option<String>,
    /// Calendar: item types switched off, comma-separated (`deadline,hearing,meeting,task`).
    hide: Option<String>,
    /// Calendar: people switched off, comma-separated names.
    skip: Option<String>,
    /// Deadlines: one matter's code.
    matter: Option<String>,
    /// Deadlines: one owner's name.
    owner: Option<String>,
    /// Tasks: a refused quick-add's message, from the task form's redirect.
    error: Option<String>,
}

fn optional_date<'de, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<Option<NaiveDate>, D::Error> {
    Option::<String>::deserialize(value)?
        .filter(|value| !value.is_empty())
        .map(|value| value.parse())
        .transpose()
        .map_err(serde::de::Error::custom)
}

#[derive(Clone, Serialize, Deserialize)]
struct CalendarInvitations {
    calendar_id: Option<String>,
    invite_participants: bool,
    participants: std::collections::BTreeMap<Uuid, String>,
    overrides: std::collections::BTreeMap<String, Vec<Uuid>>,
    events: Vec<(String, String)>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Agenda {
    csrf: String,
    person: Option<Uuid>,
    role: crate::people::ViewerRole,
    logo: Option<crate::components::AppLogo>,
    firms: Vec<(Uuid, String)>,
    firm: Option<Uuid>,
    today: NaiveDate,
    entries: Vec<Entry>,
    unread: usize,
    receipts: Vec<(String, chrono::DateTime<chrono::Utc>)>,
    bookings: Vec<(String, String)>,
    calendar_unavailable: bool,
    #[serde(default)]
    invitations: Option<CalendarInvitations>,
    review: Vec<(String, String, String, Uuid)>,
    filters: Filters,
    matters: Vec<(String, String)>,
    /// The signed-in person, for the redesigned shell's person menu and the home greeting.
    #[serde(default)]
    shell_person: Option<crate::redesign::ShellPerson>,
    /// The matters on the home page's "My matters" card, with their case stages.
    #[serde(default)]
    matter_rows: Vec<MatterRow>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Counts {
    overdue: usize,
    open_tasks: usize,
    unread: usize,
}

impl Counts {
    /// Open deadlines already past due, the sidebar's alert count.
    pub(crate) fn overdue(&self) -> usize {
        self.overdue
    }

    pub(crate) fn destinations(
        &self,
        role: crate::people::ViewerRole,
        firm: Option<Uuid>,
        everyone: bool,
    ) -> Vec<crate::components::AppNavLink> {
        let mut destinations = crate::app_chrome::workspace_destinations(role, firm);
        for link in &mut destinations {
            let selection = match (link.label.as_str(), everyone) {
                ("Home" | "Deadlines", false) => Some("mine"),
                ("Tasks", true) => Some("everyone"),
                _ => None,
            };
            if let Some(selection) = selection {
                let separator = if link.href.contains('?') { '&' } else { '?' };
                link.href.push(separator);
                link.href.push_str("assignee=");
                link.href.push_str(selection);
            }
            link.count = match link.label.as_str() {
                "Deadlines" => Some(self.overdue),
                "Tasks" => Some(self.open_tasks),
                "Inbox" => Some(self.unread),
                _ => None,
            };
        }
        destinations
    }
}

#[cfg(feature = "server")]
pub(crate) async fn workspace_counts(
    projects: &[store::projects::Project],
) -> Result<Counts, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let ids: Vec<_> = projects.iter().map(|project| project.id).collect();
    let deadlines = store::project_deadlines::list_for_projects(&ids).await;
    let now = chrono::Utc::now();
    let mut overdue = 0;
    for deadline in deadlines.map_err(server_error)? {
        if deadline.status == store::project_deadlines::STATUS_OPEN
            && deadline_timing(&deadline.due_at, None, now)?.1
        {
            overdue += 1;
        }
    }
    workspace_counts_with_overdue(&ids, overdue).await
}

#[cfg(feature = "server")]
pub(crate) async fn workspace_counts_with_overdue(
    ids: &[Uuid],
    overdue: usize,
) -> Result<Counts, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(server_error)?;
    let (tasks, unread) = tokio::join!(
        store::tasks::list_for_projects(&pg, ids),
        store::inbox::unread_count_for_projects(ids)
    );
    Ok(Counts {
        overdue,
        open_tasks: tasks
            .map_err(server_error)?
            .iter()
            .filter(|task| task.state.as_str() != "done")
            .count(),
        unread: usize::try_from(unread.map_err(server_error)?).map_err(server_error)?,
    })
}

#[cfg(feature = "server")]
pub(crate) fn deadline_timing(
    due_at: &str,
    civil_day: Option<NaiveDate>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<(NaiveDate, bool), ServerFnError> {
    let cutoff = chrono::DateTime::parse_from_rfc3339(due_at)
        .map_err(crate::lawyer_project_detail::server_error)?;
    Ok((
        civil_day.unwrap_or_else(|| cutoff.date_naive()),
        cutoff < now,
    ))
}

/// A stored instant's day and `HH:MM` on a matter calendar's clock.
#[cfg(feature = "server")]
fn on_clock<Z: chrono::TimeZone>(due_at: &str, zone: &Z) -> Option<(NaiveDate, String)>
where
    Z::Offset: std::fmt::Display,
{
    let at = chrono::DateTime::parse_from_rfc3339(due_at)
        .ok()?
        .with_timezone(zone);
    Some((at.date_naive(), at.format("%H:%M").to_string()))
}

#[cfg(feature = "server")]
pub(crate) struct ProjectScope {
    pub role: crate::people::ViewerRole,
    pub firms: Vec<(Uuid, String)>,
    pub firm: Option<Uuid>,
    pub projects: Vec<store::projects::Project>,
}

#[cfg(feature = "server")]
pub(crate) async fn project_scope(
    db: &store::application_store::ApplicationStore,
) -> Result<ProjectScope, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    use std::collections::BTreeMap;
    #[derive(Deserialize)]
    struct Filter {
        firm: Option<String>,
    }
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Filter>, _>().await?;
    let selected = query
        .firm
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<Uuid>())
        .transpose()
        .map_err(server_error)?;
    let role = crate::admin_listing::require_lawyer()
        .await
        .inspect_err(|_| {
            FullstackContext::commit_http_status(axum::http::StatusCode::FORBIDDEN, None);
        })?;
    let person = crate::admin_listing::injected_person_id().await;

    let mut projects = store::access::visible_projects_as_lawyer(
        db,
        person,
        crate::lawyer_dashboard::store_role(role),
    )
    .await
    .map_err(server_error)?;
    let mut firms = BTreeMap::new();
    for id in projects
        .iter()
        .filter_map(|p| p.firm_id)
        .collect::<std::collections::BTreeSet<_>>()
    {
        if let Some(firm) = store::firms::find_by_id(db, id)
            .await
            .map_err(server_error)?
        {
            firms.insert(id, firm.name);
        }
    }
    store::access::filter_workspace_projects(&mut projects, selected);
    Ok(ProjectScope {
        role,
        firm: selected,
        firms: firms.into_iter().collect(),
        projects,
    })
}

#[server]
pub async fn load_agenda() -> Result<Agenda, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(load_agenda_data())).await
}

#[cfg(feature = "server")]
async fn detailed_receipts(
    pg: &store::postgres::PostgresDb,
    ids: &[Uuid],
    filters: &Filters,
) -> Result<Vec<(String, chrono::DateTime<chrono::Utc>)>, ServerFnError> {
    if filters.mode.as_deref() != Some("detailed") {
        return Ok(Vec::new());
    }
    store::project_surfaces::activity_receipts(
        pg,
        store::project_surfaces::ActivityScope::Projects(ids),
    )
    .await
    .map_err(crate::lawyer_project_detail::server_error)
}

#[cfg(feature = "server")]
async fn active_matters(
    projects: Vec<store::projects::Project>,
) -> Result<Vec<(String, String)>, ServerFnError> {
    let active = store::projects::active_project_ids(&projects)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    Ok(projects
        .into_iter()
        .filter(|project| active.contains(&project.id))
        .map(|project| (project.code, project.name))
        .collect())
}

#[cfg(feature = "server")]
async fn load_agenda_data() -> Result<Agenda, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    use std::collections::HashMap;
    let axum::extract::Query(filters) =
        FullstackContext::extract::<axum::extract::Query<Filters>, _>().await?;
    let db = consume_context::<store::application_store::ApplicationStore>();
    let ProjectScope {
        role,
        firms,
        firm: selected,
        projects,
    } = project_scope(&db).await?;
    let by_id: HashMap<_, _> = projects.iter().map(|p| (p.id, p)).collect();
    let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(server_error)?;
    let actor = crate::admin_listing::injected_person_id().await;
    let review = store::deadline_proposals::pending_for_projects(&pg, &ids)
        .await
        .map_err(server_error)?
        .into_iter()
        .filter_map(|proposal| {
            let project = by_id.get(&proposal.project_id)?;
            Some((
                project.code.clone(),
                project.name.clone(),
                proposal.draft.title,
                proposal.id,
            ))
        })
        .collect();
    let now = chrono::Utc::now();
    let mut entries = recorded_agenda_entries(&db, &pg, &ids, &by_id, actor, now).await?;
    let mut calendar_unavailable = false;
    let mut invitations = None;
    if let Some(code) = filters.calendar.as_deref().filter(|code| !code.is_empty()) {
        let matter_path = format!("/app/projects/{code}");
        entries.retain(|entry| {
            entry.href == matter_path
                || entry
                    .href
                    .strip_prefix(&matter_path)
                    .is_some_and(|tail| tail.starts_with('/'))
        });
        if let Some(project) = projects.iter().find(|p| p.code == code) {
            let day = filters.day.unwrap_or(now.date_naive());
            (calendar_unavailable, invitations) =
                load_selected_calendar(&db, &pg, project, day, now, &mut entries).await?;
        }
    }
    entries.sort_by(|a, b| {
        (a.date.is_none(), a.date, &a.project, &a.title).cmp(&(
            b.date.is_none(),
            b.date,
            &b.project,
            &b.title,
        ))
    });
    let axum::Extension(csrf) =
        FullstackContext::extract::<axum::Extension<crate::csrf::CsrfToken>, _>().await?;
    Ok(Agenda {
        csrf: csrf.0,
        calendar_unavailable,
        invitations,
        receipts: detailed_receipts(&pg, &ids, &filters).await?,
        person: actor,
        role,
        logo: crate::app_chrome::app_logo_from_context().await,
        firms,
        firm: selected,
        today: now.date_naive(),
        entries,
        unread: usize::try_from(
            store::inbox::unread_count_for_projects(&ids)
                .await
                .map_err(server_error)?,
        )
        .map_err(server_error)?,
        review,
        filters,
        bookings: projects
            .iter()
            .filter_map(|project| {
                let url = url::Url::parse(project.booking_url.as_deref()?).ok()?;
                (url.scheme() == "https").then(|| (project.name.clone(), url.to_string()))
            })
            .collect(),
        shell_person: shell_person(&db, actor, role).await?,
        matter_rows: matter_rows(&pg, &projects).await?,
        matters: active_matters(projects).await?,
    })
}

#[cfg(feature = "server")]
pub(crate) fn role_label(role: crate::people::ViewerRole) -> &'static str {
    use crate::people::ViewerRole;
    match role {
        ViewerRole::Owner => "Owner",
        ViewerRole::Admin => "Admin",
        ViewerRole::Lawyer => "Lawyer",
        ViewerRole::Clerk => "Clerk",
        ViewerRole::Client => "Client",
    }
}

#[cfg(feature = "server")]
pub(crate) async fn shell_person(
    db: &store::application_store::ApplicationStore,
    actor: Option<Uuid>,
    role: crate::people::ViewerRole,
) -> Result<Option<crate::redesign::ShellPerson>, ServerFnError> {
    let Some(id) = actor else { return Ok(None) };
    Ok(store::persons::find_by_id(db, id)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?
        .map(|person| crate::redesign::ShellPerson::of(person, role)))
}

/// Each visible matter with its current case stage and that stage's place in the Firm's stage list.
#[cfg(feature = "server")]
async fn matter_rows(
    pg: &store::postgres::PostgresDb,
    projects: &[store::projects::Project],
) -> Result<Vec<MatterRow>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
    let stages = store::case_stages::board_stages(pg, &ids)
        .await
        .map_err(server_error)?;
    let mut by_firm: std::collections::HashMap<Uuid, Vec<String>> =
        std::collections::HashMap::new();
    for firm in projects
        .iter()
        .filter_map(|p| p.firm_id)
        .collect::<std::collections::BTreeSet<_>>()
    {
        let mut labels: Vec<String> = Vec::new();
        for definition in store::case_stages::list_definitions(pg, firm)
            .await
            .map_err(server_error)?
        {
            if !labels.contains(&definition.label) {
                labels.push(definition.label);
            }
        }
        by_firm.insert(firm, labels);
    }
    Ok(projects
        .iter()
        .filter(|p| p.status != "closed")
        .map(|p| {
            let stage = stages.get(&p.code).cloned();
            let stage_step = p.firm_id.and_then(|firm| {
                let labels = by_firm.get(&firm)?;
                let at = labels.iter().position(|l| Some(l) == stage.as_ref())?;
                Some((at, labels.len()))
            });
            MatterRow {
                code: p.code.clone(),
                name: p.name.clone(),
                stage,
                stage_step,
            }
        })
        .collect())
}

#[cfg(feature = "server")]
async fn deadline_owner_names(
    db: &store::application_store::ApplicationStore,
    deadlines: &[store::project_deadlines::Deadline],
) -> Result<std::collections::HashMap<Uuid, String>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let owner_ids: Vec<_> = deadlines
        .iter()
        .filter_map(|d| d.owner_person_id)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok(store::persons::find_by_ids(db, &owner_ids)
        .await
        .map_err(server_error)?
        .into_iter()
        .map(|person| (person.id, person.name))
        .collect())
}

#[cfg(feature = "server")]
/// A deadline's colored kind, as its Google Calendar event shows it.
fn deadline_tone(category: Option<&str>, authority_kind: &str) -> String {
    store::deadline_calendar::ItemKind::of_deadline(category, authority_kind)
        .slug()
        .into()
}

/// The clocks of each matter with a deadline that has a time. The calendar's clock places an item on its day and hour,
/// as the drawer and Google Calendar do; the court's labels it.
#[cfg(feature = "server")]
async fn matter_clocks(
    db: &store::application_store::ApplicationStore,
    deadlines: &[store::project_deadlines::Deadline],
    by_id: &std::collections::HashMap<Uuid, &store::projects::Project>,
) -> Result<std::collections::HashMap<Uuid, store::deadline_clocks::DeadlineClocks>, ServerFnError>
{
    use crate::lawyer_project_detail::server_error;
    let mut zones = std::collections::HashMap::new();
    let timed = |d: &store::project_deadlines::Deadline| {
        d.due_on.as_ref().is_none_or(|on| on.cutoff.is_some())
    };
    for d in deadlines.iter().filter(|d| timed(d)) {
        if zones.contains_key(&d.project_id) {
            continue;
        }
        let rows: Vec<_> = deadlines
            .iter()
            .filter(|row| row.project_id == d.project_id)
            .cloned()
            .collect();
        let matter = by_id[&d.project_id];
        let clocks = store::deadline_clocks::DeadlineClocks::for_matter(db, matter, &rows)
            .await
            .map_err(server_error)?;
        zones.insert(d.project_id, clocks);
    }
    Ok(zones)
}

/// A deadline's day, whether its cutoff has passed, its `HH:MM` and that time with its zone: a dated deadline's own day
/// and cutoff, a timed one's on its matter calendar's clock. The `HH:MM` is what the calendar grid places and posts back,
/// so only the label reads the court's clock.
#[cfg(feature = "server")]
fn deadline_day_and_time(
    d: &store::project_deadlines::Deadline,
    clocks: Option<&store::deadline_clocks::DeadlineClocks>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<(NaiveDate, bool, Option<String>, Option<String>), ServerFnError> {
    let local = match (&d.due_on, clocks) {
        (None, Some(clocks)) => on_clock(&d.due_at, &clocks.calendar()),
        _ => None,
    };
    let (date, past_cutoff) = deadline_timing(
        &d.due_at,
        d.due_on
            .as_ref()
            .map(|day| day.date)
            .or_else(|| local.as_ref().map(|(day, _)| *day)),
        now,
    )?;
    let time = match &d.due_on {
        Some(day) => day.cutoff.map(|t| t.format("%H:%M").to_string()),
        None => local.map(|(_, time)| time),
    };
    Ok((date, past_cutoff, time, deadline_when(d, clocks)))
}

/// A deadline's time as the lists show it, with its zone and the Firm's (`10 AM PT (1 PM ET)`); `None` all day.
#[cfg(feature = "server")]
fn deadline_when(
    d: &store::project_deadlines::Deadline,
    clocks: Option<&store::deadline_clocks::DeadlineClocks>,
) -> Option<String> {
    crate::project_deadlines::local_moment(d, clocks).map(crate::project_deadlines::moment_label)
}

/// How a deadline sits on the calendar: movable while open, all day unless it is an appearance, and an appearance's
/// length.
#[cfg(feature = "server")]
fn deadline_slot(d: &store::project_deadlines::Deadline) -> Slot {
    let appearance = model_appearance(&d.calendar_role, d.category.as_deref());
    Slot {
        item: (d.status == store::project_deadlines::STATUS_OPEN)
            .then(|| format!("deadline:{}", d.id)),
        all_day: d.due_on.is_some() && !appearance,
        minutes: appearance.then(|| {
            d.hearing
                .as_ref()
                .and_then(|h| h.duration_minutes)
                .map_or(90, std::num::NonZeroU32::get)
        }),
        needs_time: appearance,
        coverage: None,
        coverage_released: false,
    }
}

#[cfg(feature = "server")]
async fn recorded_agenda_entries(
    db: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    ids: &[Uuid],
    by_id: &std::collections::HashMap<Uuid, &store::projects::Project>,
    actor: Option<Uuid>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<Entry>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let deadlines = store::project_deadlines::list_for_projects(ids)
        .await
        .map_err(server_error)?;
    let tasks = store::tasks::list_for_projects(pg, ids)
        .await
        .map_err(server_error)?;
    let appearances = store::cases::current_appearances_for_projects(db, ids)
        .await
        .map_err(server_error)?;
    let mut owners = deadline_owner_names(db, &deadlines).await?;
    let hearing_ids: Vec<_> = deadlines
        .iter()
        .filter(|row| row.is_court_hearing())
        .map(|row| row.id)
        .collect();
    let work = store::hearing_work::read(pg, &hearing_ids)
        .await
        .map_err(server_error)?;
    let coverage: std::collections::HashMap<_, _> = deadlines
        .iter()
        .filter_map(|row| {
            let offer = work.get(&row.id)?.current_coverage(
                row.owner_person_id,
                row.calendar_sequence,
                chrono::DateTime::parse_from_rfc3339(&row.due_at).ok()?,
            )?;
            Some((row.id, offer))
        })
        .collect();
    let covering: Vec<_> = coverage.values().map(|offer| offer.substitute).collect();
    owners.extend(
        store::persons::find_by_ids(db, &covering)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|person| (person.id, person.name)),
    );
    let assignee_ids: Vec<Uuid> = tasks
        .iter()
        .filter_map(|t| t.assignee_id)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let assignees: std::collections::HashMap<Uuid, String> =
        store::persons::find_by_ids(db, &assignee_ids)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|person| (person.id, person.name))
            .collect();
    let zones = matter_clocks(db, &deadlines, by_id).await?;
    let mut entries = Vec::new();
    for d in deadlines {
        let p = by_id[&d.project_id];
        let offer = coverage.get(&d.id).copied();
        let clocks = zones.get(&d.project_id);
        entries.push(recorded_deadline_entry(
            d, p, clocks, &owners, offer, actor, now,
        )?);
    }
    entries.extend(task_and_court_entries(
        tasks,
        appearances,
        by_id,
        actor,
        &assignees,
    ));
    Ok(entries)
}

#[cfg(feature = "server")]
fn recorded_deadline_entry(
    d: store::project_deadlines::Deadline,
    p: &store::projects::Project,
    clocks: Option<&store::deadline_clocks::DeadlineClocks>,
    owners: &std::collections::HashMap<Uuid, String>,
    offer: Option<&model::hearing_work::CoverageOffer>,
    actor: Option<Uuid>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Entry, ServerFnError> {
    let (date, past_cutoff, time, when) = deadline_day_and_time(&d, clocks, now)?;
    let owner = d.owner_person_id.and_then(|id| owners.get(&id).cloned());
    let title = deadline_title(
        d.title.as_deref(),
        d.description.as_deref(),
        &d.authority,
        d.category.as_deref(),
    );
    let mut slot = deadline_slot(&d);
    if let Some(offer) = offer {
        let responsible = owner.as_deref().unwrap_or("Responsible lawyer");
        let substitute = owners
            .get(&offer.substitute)
            .map_or("Covering lawyer", String::as_str);
        let state = if offer.accepted_at.is_some() {
            "Accepted"
        } else {
            "Proposed"
        };
        slot.coverage = Some(format!("{responsible} · {state} coverage: {substitute}"));
        slot.coverage_released = actor == Some(offer.responsible) && offer.accepted_at.is_some();
    }
    let assigned = offer
        .filter(|offer| offer.accepted_at.is_some())
        .map(|offer| offer.substitute)
        .or(d.owner_person_id);
    Ok(Entry {
        slot,
        overdue: d.status == store::project_deadlines::STATUS_OPEN && past_cutoff,
        mine: actor.is_some() && actor == assigned,
        date: Some(date),
        kind: "Deadline".into(),
        deadline: Some(deadline_details(&d, &p.code, p.id, owners)),
        tone: deadline_tone(d.category.as_deref(), &d.authority_kind),
        category: d.category,
        title,
        project: p.name.clone(),
        href: item_href(&p.code, "deadlines", d.id),
        state: d.status,
        done_href: None,
        time,
        when,
        owner,
    })
}

/// The drawer details of one deadline on the agenda.
#[cfg(feature = "server")]
fn deadline_details(
    d: &store::project_deadlines::Deadline,
    code: &str,
    project_id: Uuid,
    owners: &std::collections::HashMap<Uuid, String>,
) -> DeadlineDetails {
    DeadlineDetails {
        owner: d.owner_person_id.map_or_else(
            || "Unassigned".into(),
            |id| {
                owners
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| "Owner name unavailable".into())
            },
        ),
        effort_minutes: d.effort_minutes,
        authority: d.authority.clone(),
        authority_kind: crate::project_deadlines::authority_kind_label(&d.authority_kind).into(),
        source_href: d
            .source_document_id
            .map(|id| format!("/app/projects/{code}/documents/{id}/download")),
        cutoff: d.due_on.as_ref().map_or_else(
            || d.due_at.clone(),
            |day| match day.cutoff {
                Some(_) => day.display_date(),
                None => format!("{} · {}", day.display_date(), day.timezone),
            },
        ),
        awaiting_review: d.calendar_review_pending,
        complete_href: Some(format!(
            "/app/api/projects/{}/deadlines/{}/complete",
            project_id, d.id
        )),
        internal_lead_days: d.internal_lead_days,
        client_lead_days: d.client_lead_days,
    }
}

/// A hearing or other appearance, which always has a time.
#[cfg(feature = "server")]
fn model_appearance(role: &str, category: Option<&str>) -> bool {
    store::project_deadlines::is_appearance_role(role, category)
}

/// The matter page row an agenda item opens on: `/app/projects/{code}/deadlines#deadline-{id}` or
/// `/app/projects/{code}/tasks#task-{id}`, the anchors those pages give each row.
#[cfg(feature = "server")]
fn item_href(code: &str, list: &str, id: Uuid) -> String {
    let row = list.strip_suffix('s').unwrap_or(list);
    format!("/app/projects/{code}/{list}#{row}-{id}")
}

/// The agenda's tasks and court dates, each on a matter in `by_id`.
#[cfg(feature = "server")]
fn task_and_court_entries(
    tasks: Vec<store::tasks::ProjectTask>,
    appearances: Vec<store::cases::Appearance>,
    by_id: &std::collections::HashMap<Uuid, &store::projects::Project>,
    actor: Option<Uuid>,
    assignees: &std::collections::HashMap<Uuid, String>,
) -> Vec<Entry> {
    let mut entries = Vec::new();
    for t in tasks {
        let Some(p) = by_id.get(&t.project_id) else {
            continue;
        };
        entries.push(Entry {
            slot: Slot {
                item: (t.state != store::tasks::TaskState::Done).then(|| format!("task:{}", t.id)),
                all_day: true,
                ..Slot::default()
            },
            overdue: false,
            mine: actor.is_some() && actor == t.assignee_id,
            date: t.due_on,
            kind: "Task".into(),
            tone: "task".into(),
            deadline: None,
            category: None,
            owner: t.assignee_id.and_then(|id| assignees.get(&id).cloned()),
            title: t.title,
            project: p.name.clone(),
            href: item_href(&p.code, "tasks", t.id),
            state: t.state.as_str().to_owned(),
            done_href: Some(format!(
                "/app/projects/{}/tasks/{}/transition",
                p.code, t.id
            )),
            time: None,
            when: None,
        });
    }
    for a in appearances {
        let Some(p) = by_id.get(&a.project_id) else {
            continue;
        };
        entries.push(Entry {
            slot: Slot::default(),
            overdue: false,
            mine: true,
            date: Some(a.scheduled_on.date_naive()),
            kind: "Court date".into(),
            tone: "hearing".into(),
            deadline: None,
            category: None,
            title: a.title,
            project: p.name.clone(),
            href: format!("/app/projects/{}", p.code),
            state: "scheduled".into(),
            done_href: None,
            time: None,
            when: None,
            owner: None,
        });
    }
    entries
}

#[cfg(feature = "server")]
async fn load_selected_calendar(
    db: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    project: &store::projects::Project,
    day: NaiveDate,
    now: chrono::DateTime<chrono::Utc>,
    entries: &mut Vec<Entry>,
) -> Result<(bool, Option<CalendarInvitations>), ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let mut options = Vec::new();
    let mut unavailable = false;
    if project.calendar_id.is_some() {
        let read = project_calendar_entries(project, day);
        match tokio::time::timeout(std::time::Duration::from_secs(8), read).await {
            Ok(Some(events)) => {
                let zone = store::projects::calendar_timezone(db, project)
                    .await
                    .map_err(server_error)?;
                let local_now = now.with_timezone(&zone);
                options = events
                    .iter()
                    .filter(|event| event.can_choose_guests(&local_now))
                    .map(|event| (event.id.clone(), guest_choice_label(event)))
                    .collect();
                let released = entries
                    .iter()
                    .filter(|entry| entry.slot.coverage_released)
                    .filter_map(|entry| entry.slot.item.as_deref())
                    .filter_map(|item| item.strip_prefix("deadline:"))
                    .collect();
                let calendar = calendar_rows(&project.code, &project.name, events, &released);
                entries.extend(calendar);
            }
            _ => unavailable = true,
        }
    }
    if project.status != "open" {
        return Ok((unavailable, None));
    }
    let policy = store::project_calendar::invitation_policy(pg, project)
        .await
        .map_err(server_error)?;
    let participants = store::project_calendar::invitation_candidates(pg, project)
        .await
        .map_err(server_error)?;
    Ok((
        unavailable,
        Some(CalendarInvitations {
            calendar_id: project.calendar_id.clone(),
            invite_participants: policy.invite_participants,
            overrides: policy.overrides,
            events: options,
            participants,
        }),
    ))
}

/// An event as the invitation form lists it. A private event's title stays private.
#[cfg(feature = "server")]
fn guest_choice_label(event: &cloud::calendar::ProjectCalendarEvent) -> String {
    let title = if matches!(
        event.visibility.as_deref(),
        Some("private" | "confidential")
    ) {
        "Busy"
    } else {
        event.summary.as_deref().unwrap_or("Calendar event")
    };
    let start = event
        .start
        .date_time
        .as_ref()
        .or(event.start.date.as_ref())
        .map_or("", String::as_str);
    format!("{title} · {start}")
}

#[cfg(feature = "server")]
async fn project_calendar_entries(
    project: &store::projects::Project,
    day: NaiveDate,
) -> Option<Vec<cloud::calendar::ProjectCalendarEvent>> {
    use dioxus_fullstack_core::FullstackContext;
    let axum::Extension(provider) =
        FullstackContext::extract::<axum::Extension<CalendarProvider>, _>()
            .await
            .ok()?;
    let first = day.with_day(1)?;
    let from =
        first.checked_sub_days(Days::new(u64::from(first.weekday().num_days_from_monday())))?;
    let until = from.checked_add_days(Days::new(42))?;
    let utc = |date: NaiveDate| {
        date.and_time(chrono::NaiveTime::MIN)
            .and_utc()
            .fixed_offset()
    };
    let reader = provider(project.id).await?;
    let events = reader
        .project_events(
            &project.code,
            project.calendar_id.as_deref()?,
            utc(from),
            utc(until),
        )
        .await
        .ok()??;
    Some(events)
}

#[cfg(feature = "server")]
fn calendar_rows(
    code: &str,
    name: &str,
    events: Vec<cloud::calendar::ProjectCalendarEvent>,
    released: &std::collections::HashSet<&str>,
) -> Vec<Entry> {
    let time = |value: &cloud::calendar::ProjectCalendarEventTime| {
        chrono::DateTime::parse_from_rfc3339(value.date_time.as_deref()?).ok()
    };
    let interval = |event: &cloud::calendar::ProjectCalendarEvent| {
        time(&event.start)
            .zip(time(&event.end))
            .filter(|(start, end)| start < end)
    };
    let is_released = |event: &cloud::calendar::ProjectCalendarEvent| {
        event
            .private_property(store::deadline_calendar::DEADLINE_ID_KEY)
            .is_some_and(|id| released.contains(id))
    };
    let released_occurrences: std::collections::HashSet<_> = events
        .iter()
        .filter(|event| is_released(event))
        .filter_map(|event| event.ical_uid.clone().zip(interval(event)))
        .collect();
    let mut rows = Vec::<Option<Entry>>::new();
    let mut occurrences = std::collections::HashMap::<_, usize>::new();
    let mut intervals = std::collections::BTreeMap::new();
    for event in events {
        // A recurring event shares an iCalUID across occurrences. Match the interval as well.
        let occupied = interval(&event);
        let key = event
            .ical_uid
            .clone()
            .filter(|uid| !uid.is_empty())
            .zip(occupied);
        let busy = event.transparency.as_deref() != Some("transparent")
            && !is_released(&event)
            && !key
                .as_ref()
                .is_some_and(|key| released_occurrences.contains(key));
        let private = matches!(
            event.visibility.as_deref(),
            Some("private" | "confidential")
        );
        // The recorded Deadline already has an agenda row. Its busy Calendar
        // mirror still contributes to conflicts with other appointments.
        let row = calendar_entry(code, name, event);
        if let Some(key) = key {
            match occurrences.entry(key) {
                std::collections::hash_map::Entry::Occupied(existing) => {
                    if let Some(interval) = occupied.filter(|_| busy) {
                        intervals.insert(*existing.get(), interval);
                    }
                    if rows[*existing.get()].is_some() && (private || row.is_none()) {
                        rows[*existing.get()] = row;
                    }
                    continue;
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(rows.len());
                }
            }
        }
        if let Some(interval) = occupied.filter(|_| busy) {
            intervals.insert(rows.len(), interval);
        }
        rows.push(row);
    }
    let mut ordered: Vec<_> = intervals.into_iter().collect();
    ordered.sort_by_key(|(_, interval)| *interval);
    let mut latest_end = None;
    let mut ends = std::collections::BTreeSet::new();
    let starts: std::collections::BTreeSet<_> = ordered.iter().map(|(_, (s, _))| *s).collect();
    for (position, &(row, (start, end))) in ordered.iter().enumerate() {
        let overlap = latest_end.is_some_and(|prior| prior > start)
            || ordered
                .get(position + 1)
                .is_some_and(|(_, (next, _))| *next < end);
        let adjacent = ends.contains(&start) || starts.contains(&end);
        if let Some(entry) = &mut rows[row] {
            match (overlap, adjacent) {
                (true, true) => entry.state = "Overlapping commitment · Zero-minute buffer".into(),
                (true, false) => entry.state = "Overlapping commitment".into(),
                (false, true) => entry.state = "Zero-minute buffer".into(),
                (false, false) => {}
            }
        }
        latest_end = Some(latest_end.map_or(end, |prior| std::cmp::max(prior, end)));
        ends.insert(end);
    }
    rows.into_iter().flatten().collect()
}

#[cfg(feature = "server")]
fn calendar_entry(
    code: &str,
    name: &str,
    event: cloud::calendar::ProjectCalendarEvent,
) -> Option<Entry> {
    if event.private_property(store::deadline_calendar::MARKER_KEY)
        == Some(store::deadline_calendar::MARKER_VALUE)
    {
        return None;
    }
    let date = event
        .start
        .date
        .as_deref()
        .and_then(|d| d.parse().ok())
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(event.start.date_time.as_deref()?)
                .ok()
                .map(|d| d.date_naive())
        })?;
    let time = event
        .start
        .date_time
        .as_deref()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.format("%H:%M").to_string());
    let title = if matches!(
        event.visibility.as_deref(),
        Some("private" | "confidential")
    ) {
        "Busy".to_string()
    } else {
        event.summary.unwrap_or_else(|| "Calendar event".into())
    };
    Some(Entry {
        slot: Slot::default(),
        overdue: false,
        mine: false,
        date: Some(date),
        kind: "Project Calendar".into(),
        tone: "meeting".into(),
        deadline: None,
        category: None,
        title,
        project: name.into(),
        href: format!("/app/projects/{code}"),
        state: "scheduled".into(),
        done_href: None,
        time,
        when: None,
        owner: None,
    })
}

#[component]
fn AgendaPage(surface: Surface) -> Element {
    let resource = use_server_future(load_agenda)?;
    let value = resource.read();
    let Some(Ok(view)) = value.as_ref() else {
        return rsx! { main { h1 { "{surface.label()}" } p { role: "alert", "Your agenda could not be loaded." } } };
    };
    agenda_body(view, surface)
}

pub(crate) fn activity_receipts(receipts: &[(String, chrono::DateTime<chrono::Utc>)]) -> Element {
    rsx! {
        section { class: "workspace-card", h2 { "Integration activity" }
            if receipts.is_empty() { p { "No integration activity recorded for this scope." } }
            else { dl {
                for (source, recorded) in receipts {
                    dt { "{source}" }
                    dd { time { datetime: recorded.to_rfc3339(), {recorded.format("%Y-%m-%d %H:%M UTC").to_string()} } }
                }
            } }
        }
    }
}

/// The four workspace pages in the redesigned shell. Each page reads its own filters from the query; the shell's
/// sidebar counts are the viewer's own unless the page asked for everyone's.
fn agenda_body(view: &Agenda, surface: Surface) -> Element {
    let mode = view.filters.mode.as_deref().unwrap_or("focused");
    let everyone = view.filters.assignee.as_deref().map_or(
        matches!(surface, Surface::Home | Surface::Deadlines),
        |selection| selection == "everyone",
    );
    let range = view
        .filters
        .range
        .filter(|days| [7, 14, 30].contains(days))
        .unwrap_or(7);
    let kind = view.filters.kind.as_deref().unwrap_or("");
    let scoped = view
        .entries
        .iter()
        .filter(|e| surface == Surface::Calendar || everyone || e.mine);
    let overdue = scoped.clone().filter(|e| e.overdue).count();
    let open_tasks = scoped
        .filter(|e| e.kind == "Task" && e.state != "done")
        .count();
    let destinations = Counts {
        overdue,
        open_tasks,
        unread: view.unread,
    }
    .destinations(
        view.role,
        view.firm,
        surface == Surface::Calendar || everyone,
    );
    let body = match surface {
        Surface::Home => rsx! {
            div { id: "workspace-filters",
                {home::home(view, mode, everyone, range, kind)}
            }
        },
        Surface::Deadlines => deadlines::deadlines(view),
        Surface::Calendar => calendar::calendar(view),
        Surface::Tasks => tasks::tasks(view),
    };
    rsx! {
        document::Title { "{surface.label()} · Navigator" }
        crate::redesign::Shell {
            destinations,
            active: surface.label(),
            logo: view.logo.clone(),
            person: view.shell_person.clone(),
            firms: crate::redesign::ShellFirms { firms: view.firms.clone(), selected: view.firm, path: surface.path().into() },
            alerts: overdue + view.review.len(),
            {body}
        }
    }
}

#[component]
pub fn WorkspaceHome() -> Element {
    rsx! { AgendaPage { surface: Surface::Home } }
}
#[component]
pub fn WorkspaceCalendar() -> Element {
    rsx! { AgendaPage { surface: Surface::Calendar } }
}
#[component]
pub fn WorkspaceDeadlines() -> Element {
    rsx! { AgendaPage { surface: Surface::Deadlines } }
}
#[component]
pub fn WorkspaceTasks() -> Element {
    rsx! { AgendaPage { surface: Surface::Tasks } }
}

/// The prototype's due tag ("3 days", "Tomorrow", "2d overdue") for a page outside the agenda.
pub(crate) fn due_tag_for(today: NaiveDate, date: NaiveDate) -> Element {
    home::due_tag(today, date, false)
}

/// The name a deadline shows: its title, else the first line of its description, else of its authority (which reads
/// as a name, "Defendant's pre-hearing memorandum due"), else one drawn from its category. Cut to 80 characters.
#[cfg(feature = "server")]
pub(crate) fn deadline_title(
    title: Option<&str>,
    description: Option<&str>,
    authority: &str,
    category: Option<&str>,
) -> String {
    let named = |text: &str| {
        text.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_owned)
    };
    title
        .and_then(named)
        .or_else(|| description.and_then(named))
        .or_else(|| named(authority))
        .map_or_else(
            || match crate::project_deadlines::category_label(category.unwrap_or_default().trim()) {
                "" | "Uncategorized" => "Deadline".into(),
                "Hearing" => "Court date".into(),
                label => format!("{label} deadline"),
            },
            |line| match line.char_indices().nth(80) {
                Some((at, _)) => format!("{}…", line[..at].trim_end()),
                None => line,
            },
        )
}

#[cfg(test)]
pub(super) mod tests {
    /// A page whose server load fails outside a request says it could not load, and shows nothing else.
    #[test]
    fn each_page_says_so_when_its_load_fails_outside_a_request() {
        use dioxus::prelude::*;
        type Page = fn() -> Element;
        let pages: Vec<(Page, &str)> = vec![
            (super::WorkspaceHome, "<h1>Home</h1>"),
            (super::WorkspaceCalendar, "<h1>Calendar</h1>"),
            (super::WorkspaceDeadlines, "<h1>Deadlines</h1>"),
            (super::WorkspaceTasks, "<h1>Tasks</h1>"),
            (crate::billing_pages::BillingExpenses, "<h1>Expenses</h1>"),
            (crate::billing_pages::BillingMatters, "<h1>Matters</h1>"),
            (crate::billing_pages::BillingInvoices, "<h1>Invoices</h1>"),
            (crate::billing_pages::BillingReports, "<h1>Reports</h1>"),
            (crate::billing_pages::BillingSettings, "<h1>Settings</h1>"),
            (crate::billing_pages::BillingRates, "<h1>Rates</h1>"),
            (
                crate::billing_dashboard::BillingDashboard,
                "Billing is unavailable. Check the date range",
            ),
            (
                crate::lawyer_dashboard::reports::Reports,
                "Reports could not be loaded.",
            ),
            (
                crate::hearing_coverage::HearingBoard,
                "Court dates could not be loaded.",
            ),
            (
                crate::hearing_coverage::HearingPage,
                "Court date could not be loaded",
            ),
            (crate::notation_run::NotationRun, "Failed to load this run."),
            (
                crate::client_workspace::ClientWorkspacePage,
                "No page is available at this address.",
            ),
            (
                crate::workspace_documents::Documents,
                "Documents could not be loaded.",
            ),
            (
                crate::workspace_contacts::Contacts,
                "Contacts could not be loaded.",
            ),
            (
                crate::admin_people_new::AdminPeopleNew,
                "Failed to load the form.",
            ),
            (
                crate::communication_dashboard::Communications,
                "Communications are unavailable.",
            ),
            (crate::admin_landing::AdminLandingEntry, "Failed to load."),
            (
                crate::intake_review::IntakeReview,
                "Failed to load this notation.",
            ),
            (
                crate::portal_project_list::ClientProjects,
                "Failed to load your projects.",
            ),
            (crate::reask::Reask, "Failed to load the flagged answers."),
            (
                crate::schedules::LawyerSchedules,
                "Failed to load schedules.",
            ),
            (crate::team_home::TeamHome, "Failed to load the team home."),
            (crate::walker_step::WalkerStep, "Failed to load this step."),
        ];
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for (page, refusal) in pages {
            let mut dom = VirtualDom::new(page);
            dom.provide_root_context(store::application_store::ApplicationStore::uninitialized());
            dom.rebuild_in_place();
            runtime.block_on(dom.wait_for_suspense());
            let html = dioxus_ssr::render(&dom);
            assert!(html.contains(refusal), "{refusal}: {html}");
        }
    }

    /// Pages that resolve a viewer with no signed-in person render their signed-out fallback.
    #[test]
    fn pages_without_a_signed_in_person_render_their_fallback() {
        use dioxus::prelude::*;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for (page, fallback) in [
            (
                crate::assistant_chat::AssistantChat as fn() -> Element,
                "<h1>Chat not found</h1>",
            ),
            (crate::notation_show::NotationShow, "Notation not found"),
        ] {
            let mut dom = VirtualDom::new(page);
            dom.provide_root_context(store::application_store::ApplicationStore::uninitialized());
            dom.rebuild_in_place();
            runtime.block_on(dom.wait_for_suspense());
            let html = dioxus_ssr::render(&dom);
            assert!(html.contains(fallback), "{fallback}: {html}");
        }
    }

    #[test]
    fn a_page_outside_the_agenda_wears_the_same_due_tag() {
        let today = chrono::NaiveDate::from_ymd_opt(2099, 3, 1).unwrap();
        let tag = dioxus_ssr::render_element(super::due_tag_for(today, today.succ_opt().unwrap()));
        assert!(tag.contains("Tomorrow"), "{tag}");
    }
    /// A check-off returns only to a workspace page or a matter page on this site, filters kept.
    #[test]
    fn a_check_off_returns_only_to_a_workspace_or_matter_page() {
        use super::return_path;
        for kept in [
            "/app/deadlines?owner=me",
            "/app/home",
            "/app/projects/tansy/deadlines",
        ] {
            assert_eq!(return_path(kept), Some(kept));
        }
        for refused in [
            "//evil.example",
            "https://evil.example/app/home",
            "/app/projects/\\evil",
            "/app/deadlines?next=//evil.example",
            "/app/billing",
            "/app/projects/tansy#x",
        ] {
            assert_eq!(return_path(refused), None, "{refused:?}");
        }
    }

    use super::*;

    /// A deadline or task opens on its own row in the matter, not at the top of the matter's list.
    #[cfg(feature = "server")]
    #[test]
    fn an_agenda_item_links_to_its_own_row() {
        let id = Uuid::nil();
        assert_eq!(
            item_href("tansy", "deadlines", id),
            format!("/app/projects/tansy/deadlines#deadline-{id}")
        );
        assert_eq!(
            item_href("tansy", "tasks", id),
            format!("/app/projects/tansy/tasks#task-{id}")
        );
    }
    #[cfg(feature = "server")]
    #[test]
    fn an_untitled_deadline_is_named_by_its_description() {
        assert_eq!(
            deadline_title(Some("Answer due"), Some("ignored"), "rule", None),
            "Answer due"
        );
        assert_eq!(
            deadline_title(
                None,
                Some("\n  Serve initial disclosures\nunder NRCP 16.1"),
                "",
                None
            ),
            "Serve initial disclosures"
        );
        assert_eq!(
            deadline_title(
                Some(""),
                None,
                "Defendant's pre-hearing memorandum due",
                Some("court")
            ),
            "Defendant's pre-hearing memorandum due"
        );
        assert_eq!(
            deadline_title(None, None, " ", Some("discovery")),
            "Discovery deadline"
        );
        assert_eq!(
            deadline_title(None, None, "", Some("hearing")),
            "Court date"
        );
        assert_eq!(deadline_title(Some(" "), None, "", None), "Deadline");
        assert!(deadline_title(None, Some(&"x".repeat(120)), "", None).ends_with('…'));
    }
    #[cfg(feature = "server")]
    #[test]
    fn a_repeated_calendar_occurrence_keeps_an_overlapping_meeting_and_the_next_hearing() {
        let event = |id, uid, title, start, end| {
            serde_json::from_value(serde_json::json!({
                "id": id, "iCalUID": uid, "summary": title,
                "start": {"dateTime": start}, "end": {"dateTime": end}
            }))
            .unwrap()
        };
        let events = vec![
            event(
                "hearing",
                "series",
                "Hearing",
                "2026-12-01T09:00:00-06:00",
                "2026-12-01T10:00:00-06:00",
            ),
            event(
                "copy",
                "series",
                "Hearing",
                "2026-12-01T15:00:00Z",
                "2026-12-01T16:00:00Z",
            ),
            event(
                "meeting",
                "call",
                "Consultation",
                "2026-12-01T09:15:00-06:00",
                "2026-12-01T09:45:00-06:00",
            ),
            event(
                "handoff",
                "adjacent",
                "Next consultation",
                "2026-12-01T16:00:00Z",
                "2026-12-01T16:30:00Z",
            ),
            event(
                "later",
                "series",
                "Hearing",
                "2026-12-08T09:00:00-06:00",
                "2026-12-08T10:00:00-06:00",
            ),
        ];
        let rows = calendar_rows(
            "synthetic",
            "Synthetic matter",
            events,
            &std::collections::HashSet::new(),
        );
        assert_eq!(
            rows.iter()
                .find(|r| r.title == "Consultation")
                .unwrap()
                .state,
            "Overlapping commitment"
        );
        assert_eq!(
            rows.iter()
                .find(|r| r.title == "Next consultation")
                .unwrap()
                .state,
            "Zero-minute buffer"
        );
        assert_eq!(rows.iter().filter(|row| row.title == "Hearing").count(), 2);
        assert_eq!(
            rows.iter()
                .filter(|row| row.title == "Consultation")
                .count(),
            1
        );
    }

    #[cfg(feature = "server")]
    #[test]
    fn a_hearing_mirror_blocks_the_booking_without_adding_a_duplicate_row() {
        let events = |booking_start, booking_end| {
            [
                serde_json::json!({
                    "id": "hearing", "iCalUID": "one-hearing", "summary": "Hearing",
                    "start": {"dateTime": "2026-12-01T15:00:00Z"},
                    "end": {"dateTime": "2026-12-01T16:00:00Z"},
                    "extendedProperties": {"private": {
                        (store::deadline_calendar::MARKER_KEY): store::deadline_calendar::MARKER_VALUE,
                        (store::deadline_calendar::DEADLINE_ID_KEY): "synthetic-deadline",
                    }},
                }),
                serde_json::json!({
                    "id": "booking", "iCalUID": "booking", "summary": "Consultation",
                    "start": {"dateTime": booking_start}, "end": {"dateTime": booking_end},
                }),
            ]
            .into_iter()
            .map(|event| serde_json::from_value(event).unwrap())
            .collect()
        };
        let rows = calendar_rows(
            "synthetic",
            "Synthetic matter",
            events("2026-12-01T15:15:00Z", "2026-12-01T15:45:00Z"),
            &std::collections::HashSet::new(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Consultation");
        assert_eq!(rows[0].state, "Overlapping commitment");
        let covered = calendar_rows(
            "synthetic",
            "Synthetic matter",
            events("2026-12-01T15:15:00Z", "2026-12-01T15:45:00Z"),
            &["synthetic-deadline"].into_iter().collect(),
        );
        assert_eq!(covered.len(), 1);
        assert_ne!(covered[0].state, "Overlapping commitment");
        let moved = calendar_rows(
            "synthetic",
            "Synthetic matter",
            events("2026-12-01T16:00:00Z", "2026-12-01T16:30:00Z"),
            &std::collections::HashSet::new(),
        );
        assert_eq!(moved[0].state, "Zero-minute buffer");
    }

    #[cfg(feature = "server")]
    #[test]
    fn live_calendar_rows_preserve_the_civil_day_mask_private_titles_and_skip_mirrored_deadlines() {
        let mut event = serde_json::json!({"id":"synthetic","summary":"Synthetic preparation","start":{"dateTime":"2026-12-04T23:30:00-08:00"},"end":{"dateTime":"2026-12-05T00:30:00-08:00"}});
        let read = |json: &serde_json::Value| {
            calendar_entry(
                "sample-estate",
                "Sample estate",
                serde_json::from_value(json.clone()).unwrap(),
            )
        };
        let entry = read(&event).unwrap();
        assert_eq!(entry.title, "Synthetic preparation");
        assert_eq!(entry.date, NaiveDate::from_ymd_opt(2026, 12, 4));
        event["visibility"] = "private".into();
        assert_eq!(read(&event).unwrap().title, "Busy");
        event["extendedProperties"] =
            serde_json::json!({"private":{"navigator_mirror":"deadline"}});
        assert!(read(&event).is_none());
    }

    pub(super) fn sample_agenda() -> Agenda {
        let today = NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
        let pending = Entry {
            slot: Slot::default(),
            overdue: true,
            mine: true,
            date: today.pred_opt(),
            kind: "Deadline".into(),
            deadline: None,
            category: Some("court".into()),
            title: "Review fixture motion".into(),
            project: "Sample litigation".into(),
            href: "/app/projects/sample-litigation/deadlines".into(),
            state: "open".into(),
            done_href: None,
            time: None,
            when: None,
            owner: None,
            tone: String::new(),
        };
        let finished = Entry {
            slot: Slot::default(),
            overdue: false,
            title: "Completed fixture filing".into(),
            state: "complete".into(),
            ..pending.clone()
        };
        Agenda {
            csrf: String::new(),
            person: None,
            role: crate::people::ViewerRole::Lawyer,
            logo: None,
            firms: Vec::new(),
            firm: None,
            today,
            entries: vec![pending, finished],
            unread: 0,
            receipts: Vec::new(),
            bookings: Vec::new(),
            calendar_unavailable: false,
            invitations: None,
            review: Vec::new(),
            matters: Vec::new(),
            shell_person: None,
            matter_rows: Vec::new(),
            filters: Filters {
                status: Some("overdue".into()),
                ..Default::default()
            },
        }
    }

    #[test]
    fn the_deadlines_list_groups_later_weeks_and_narrows_to_one_matter() {
        let mut view = sample_agenda();
        let detail = |effort_minutes| DeadlineDetails {
            owner: "Example Lawyer".into(),
            effort_minutes,
            authority: "Synthetic briefing order".into(),
            authority_kind: "Court order".into(),
            source_href: None,
            cutoff: String::new(),
            awaiting_review: false,
            complete_href: None,
            internal_lead_days: None,
            client_lead_days: None,
        };
        let mut next_week = view.entries[0].clone();
        next_week.overdue = false;
        next_week.date = view.today.checked_add_days(chrono::Days::new(8));
        next_week.title = "Next week fixture reply".into();
        next_week.deadline = Some(detail(90));
        let mut later = next_week.clone();
        later.date = view.today.checked_add_days(chrono::Days::new(30));
        later.title = "Later fixture brief".into();
        later.deadline = Some(detail(120));
        view.entries = vec![next_week, later, view.entries[1].clone()];
        view.filters.status = Some("bogus".into());
        view.filters.term = Some("FIXTURE".into());
        view.filters.matter = Some("sample-litigation".into());
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        for expected in [
            "Next week",
            "Later",
            "Next week fixture reply",
            "Later fixture brief",
            "90 min est.",
            "2 h est.",
            "Showing sample-litigation only.",
        ] {
            assert!(html.contains(expected), "missing {expected}: {html}");
        }
        assert!(!html.contains("Completed fixture filing"), "{html}");
        view.filters.status = Some("complete".into());
        view.filters.term = None;
        let completed = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(
            completed.contains("Completed fixture filing"),
            "{completed}"
        );
    }

    #[test]
    fn deadline_review_shows_the_owner_estimate_and_document_behind_the_cutoff() {
        let mut view = sample_agenda();
        view.entries[0].deadline = Some(DeadlineDetails {
            owner: "Example Lawyer".into(),
            effort_minutes: 180,
            authority: "Signed scheduling order, page 2".into(),
            authority_kind: "Court order".into(),
            source_href: Some("/app/projects/sample-litigation/documents/example/download".into()),
            cutoff: "2026-11-28T16:30:00-08:00".into(),
            awaiting_review: true,
            complete_href: Some(
                "/app/api/projects/project-id/deadlines/deadline-id/complete".into(),
            ),
            internal_lead_days: None,
            client_lead_days: None,
        });
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        for expected in [
            "Example Lawyer",
            "3 h est.",
            "Signed scheduling order, page 2",
            "2026-11-28T16:30:00-08:00",
            "Awaiting lawyer review",
            "/documents/example/download",
        ] {
            assert!(html.contains(expected), "{expected}");
        }
    }

    #[test]
    fn only_open_deadlines_in_the_deadline_list_offer_completion() {
        let mut view = sample_agenda();
        view.entries[0].deadline = Some(DeadlineDetails {
            owner: "Example Lawyer".into(),
            effort_minutes: 0,
            authority: String::new(),
            authority_kind: "Internal".into(),
            source_href: None,
            cutoff: "2026-11-28".into(),
            awaiting_review: false,
            complete_href: Some(
                "/app/api/projects/project-id/deadlines/deadline-id/complete".into(),
            ),
            internal_lead_days: None,
            client_lead_days: None,
        });
        view.entries[1].deadline = view.entries[0].deadline.clone();
        view.csrf = "synthetic-csrf".into();
        let open = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(
            open.contains("action=\"/app/api/projects/project-id/deadlines/deadline-id/complete\"")
        );
        assert!(open.contains("value=\"synthetic-csrf\""));
        assert!(open.contains("Mark complete"));
        assert!(
            !dioxus_ssr::render_element(agenda_body(&view, Surface::Home))
                .contains("Mark complete")
        );
        view.filters.status = Some("complete".into());
        let completed = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(completed.contains("Completed fixture filing"));
        assert!(!completed.contains("Mark complete"));
    }

    #[test]
    fn completed_deadline_names_its_category_in_the_list_and_calendar() {
        let mut view = sample_agenda();
        view.filters.status = Some("complete".into());
        let row = &mut view.entries[1];
        row.category = Some("discovery".into());
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(html.contains("Completed fixture filing") && html.contains(">Discovery<"));
        // The calendar chip names the deadline alone; its colour carries the type, as in the prototype.
        view.filters.mode = Some("month".into());
        let calendar = dioxus_ssr::render_element(agenda_body(&view, Surface::Calendar));
        assert!(calendar.contains("Completed fixture filing"));
    }

    #[test]
    fn a_dated_task_appears_in_tasks_and_on_calendar_until_hidden() {
        let mut view = sample_agenda();
        view.entries.push(Entry {
            slot: Slot::default(),
            kind: "Task".into(),
            title: "Review the synthetic exhibit index".into(),
            state: "todo".into(),
            date: Some(view.today),
            ..view.entries[0].clone()
        });
        let tasks = dioxus_ssr::render_element(agenda_body(&view, Surface::Tasks));
        assert!(tasks.contains("Review the synthetic exhibit index"));
        // The prototype's calendar carries dated tasks, under the Show → Tasks toggle.
        for mode in ["week", "month", "agenda"] {
            view.filters.mode = Some(mode.into());
            view.filters.hide = None;
            let calendar = dioxus_ssr::render_element(agenda_body(&view, Surface::Calendar));
            assert!(
                calendar.contains("Review the synthetic exhibit index"),
                "{mode}"
            );
            view.filters.hide = Some("task".into());
            let hidden = dioxus_ssr::render_element(agenda_body(&view, Surface::Calendar));
            assert!(
                !hidden.contains("Review the synthetic exhibit index"),
                "{mode}"
            );
        }
    }

    #[test]
    fn due_by_includes_the_cutoff_and_filters_before_pagination() {
        let mut view = sample_agenda();
        view.filters = serde_json::from_value(serde_json::json!({
            "due_by": view.today, "page[offset]": 25
        }))
        .unwrap();
        let template = view.entries[0].clone();
        view.entries.extend((1..=25).map(|i| Entry {
            slot: Slot::default(),
            date: Some(view.today),
            title: format!("Due on cutoff {i}"),
            ..template.clone()
        }));
        view.entries.push(Entry {
            slot: Slot::default(),
            date: view.today.succ_opt(),
            title: "After cutoff".into(),
            ..template
        });
        let page = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(page.contains("Page 2 of 2") && page.contains("Due on cutoff 25"));
        assert!(!page.contains("After cutoff"));
    }

    #[cfg(feature = "server")]
    #[test]
    fn a_coverage_offer_names_both_lawyers_and_moves_the_hearing_once_accepted() {
        let responsible = Uuid::now_v7();
        let substitute = Uuid::now_v7();
        let deadline = store::project_deadlines::Deadline {
            id: Uuid::now_v7(),
            project_id: Uuid::nil(),
            title: Some("Synthetic hearing".into()),
            description: None,
            hearing: None,
            effort_minutes: 0,
            effort_source: None,
            due_on: None,
            due_at: "2026-12-22T18:00:00Z".into(),
            authority_kind: "court_order".into(),
            authority: "Order setting hearing".into(),
            source: "lawyer".into(),
            source_document_id: None,
            owner_person_id: Some(responsible),
            status: "open".into(),
            calendar_role: "firm".into(),
            category: Some("hearing".into()),
            internal_lead_days: None,
            client_lead_days: None,
            replay_key: None,
            inserted_at: String::new(),
            updated_at: String::new(),
            calendar_sequence: None,
            calendar_review_pending: false,
            satisfied_by_efiling_id: None,
            filing: None,
        };
        let project: store::projects::Project = serde_json::from_value(serde_json::json!({
            "id": Uuid::nil(), "code": "example", "name": "Example", "status": "open",
            "brand": "neon", "entity_id": Uuid::nil(),
            "inserted_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z",
        }))
        .unwrap();
        let owners = [
            (responsible, "Leo Aries".to_string()),
            (substitute, "Sam Other".to_string()),
        ]
        .into();
        let mut offer = model::hearing_work::CoverageOffer {
            id: Uuid::now_v7(),
            responsible,
            substitute,
            calendar_sequence: None,
            starts_at: "2026-12-22T18:00:00Z".parse().unwrap(),
            offered_at: chrono::Utc::now(),
            accepted_at: None,
        };
        let now = "2026-12-01T00:00:00Z".parse().unwrap();
        let entry = |offer: &model::hearing_work::CoverageOffer, actor| {
            recorded_deadline_entry(
                deadline.clone(),
                &project,
                None,
                &owners,
                Some(offer),
                Some(actor),
                now,
            )
            .unwrap()
        };

        let proposed = entry(&offer, responsible);
        assert_eq!(
            proposed.slot.coverage.as_deref(),
            Some("Leo Aries · Proposed coverage: Sam Other")
        );
        assert!(!proposed.slot.coverage_released);
        assert!(proposed.mine);
        assert!(!entry(&offer, substitute).mine);

        offer.accepted_at = Some(chrono::Utc::now());
        let accepted = entry(&offer, responsible);
        assert_eq!(
            accepted.slot.coverage.as_deref(),
            Some("Leo Aries · Accepted coverage: Sam Other")
        );
        assert!(accepted.slot.coverage_released);
        assert!(!accepted.mine);
        assert!(entry(&offer, substitute).mine);

        offer.substitute = Uuid::now_v7();
        assert_eq!(
            entry(&offer, responsible).slot.coverage.as_deref(),
            Some("Leo Aries · Accepted coverage: Covering lawyer")
        );
    }

    #[cfg(feature = "server")]
    #[test]
    fn a_timed_deadline_shows_on_the_matter_calendars_clock_not_utc() {
        // A 10:15 meeting in New York (UTC-4 in September) is stored as 14:15 UTC.
        let new_york = chrono::FixedOffset::west_opt(4 * 3600).unwrap();
        assert_eq!(
            on_clock("2026-09-15T14:15:00+00:00", &new_york),
            Some((
                NaiveDate::from_ymd_opt(2026, 9, 15).unwrap(),
                "10:15".into()
            ))
        );
        // A late hearing stays on its own day, not the next UTC day.
        let pacific = chrono::FixedOffset::west_opt(7 * 3600).unwrap();
        assert_eq!(
            on_clock("2026-09-16T03:30:00Z", &pacific),
            Some((
                NaiveDate::from_ymd_opt(2026, 9, 15).unwrap(),
                "20:30".into()
            ))
        );
        assert_eq!(on_clock("not a time", &pacific), None);
    }

    #[cfg(feature = "server")]
    #[test]
    fn an_agenda_time_names_its_zone_and_new_yorks() {
        let pacific: store::projects::CalendarZone = "America/Los_Angeles".parse().unwrap();
        let at = |utc: &str| {
            chrono::DateTime::parse_from_rfc3339(utc)
                .unwrap()
                .with_timezone(&pacific)
        };
        assert_eq!(
            crate::project_deadlines::moment_label(at("2026-12-22T18:00:00Z")),
            "10 AM PT (1 PM ET)"
        );
        assert_eq!(
            crate::project_deadlines::moment_label(
                at("2026-12-22T18:00:00Z").with_timezone(&store::projects::FIRM_CLOCK)
            ),
            "1 PM ET"
        );
        // The drawer keeps its own wording and adds the zone after it.
        assert_eq!(
            crate::project_deadlines::zone_suffix(at("2026-12-22T18:00:00Z")),
            "PT (1 PM ET)"
        );
    }

    #[test]
    fn overdue_follows_the_recorded_instant_across_midnight_and_offsets() {
        let now = "2026-11-29T01:00:00Z".parse().unwrap();
        let civil = NaiveDate::from_ymd_opt(2026, 11, 28).unwrap();
        // A civil date in Pacific time remains open until its local midnight.
        assert_eq!(
            deadline_timing("2026-11-29T00:00:00-08:00", Some(civil), now).unwrap(),
            (civil, false)
        );
        let today = now.date_naive();
        assert_eq!(
            deadline_timing("2026-11-29T00:59:59Z", None, now).unwrap(),
            (today, true)
        );
        assert_eq!(
            deadline_timing("2026-11-29T01:00:00Z", None, now).unwrap(),
            (today, false)
        );
    }

    #[test]
    fn assigned_home_total_and_deadline_link_follow_the_selected_assignee() {
        let mut view = sample_agenda();
        view.entries.push(Entry {
            slot: Slot::default(),
            mine: false,
            title: "Another lawyer's filing".into(),
            ..view.entries[0].clone()
        });
        view.filters.assignee = Some("mine".into());
        for mode in ["focused", "detailed"] {
            view.filters.mode = Some(mode.into());
            let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Home));
            let decoded = html.replace("&#38;", "&").replace("&amp;", "&");
            let (_, tile) = decoded
                .split_once("href=\"/app/deadlines?status=overdue&assignee=mine\"")
                .unwrap();
            let tile = &tile[..tile.find("</a>").unwrap()];
            assert!(
                tile.contains("Overdue") && tile.contains(">1</span>"),
                "{mode}: {tile}"
            );
        }
    }

    #[test]
    fn my_deadlines_select_me_even_when_i_own_none_yet() {
        let mut view = sample_agenda();
        view.shell_person = Some(crate::redesign::ShellPerson {
            name: "Lena Lawyer".into(),
            role: "Lawyer".into(),
            photo: false,
        });
        view.filters.assignee = Some("mine".into());
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(
            html.contains(r#"<option value="Lena Lawyer" selected"#),
            "the Owner filter names me rather than falling back to Everyone: {html}"
        );
    }

    #[test]
    fn tasks_page_paginates_open_and_completed_separately() {
        let mut view = sample_agenda();
        let template = Entry {
            kind: "Task".into(),
            ..view.entries[0].clone()
        };
        view.entries = ["todo", "done"]
            .into_iter()
            .flat_map(|state| {
                let template = template.clone();
                (1..=51).map(move |index| Entry {
                    title: format!("{state} task {index:02}"),
                    state: state.into(),
                    ..template.clone()
                })
            })
            .collect();
        view.filters.assignee = Some("everyone".into());
        view.firm = Some(Uuid::nil());
        let render = |view: &Agenda| dioxus_ssr::render_element(agenda_body(view, Surface::Tasks));
        let html = render(&view);
        assert_eq!(html.matches("class=\"item\"").count(), 50);
        assert!(html.contains("todo task 50"));
        assert!(!html.contains("todo task 51"));
        assert!(!html.contains("done task 01"));
        assert!(html.contains("Page 1 of 2"));
        assert!(html.contains("page%5Boffset%5D=50"));

        view.filters.offset = Some(50);
        let html = render(&view);
        assert_eq!(html.matches("class=\"item\"").count(), 1);
        assert!(html.contains("todo task 51"));
        assert!(html.contains("Page 2 of 2"));
        assert!(html.contains(&format!(
            "/app/tasks?assignee=everyone&#38;firm={}&#38;status=complete\"",
            Uuid::nil()
        )));

        view.filters.status = Some("complete".into());
        view.filters.offset = None;
        let html = render(&view);
        assert_eq!(html.matches("class=\"item done\"").count(), 50);
        assert!(html.contains("Page 1 of 2"));
        assert!(html.contains("status=complete&#38;page%5Boffset%5D=50"));
        assert!(!html.contains("todo task 01"));

        view.filters.offset = Some(u64::MAX);
        let html = render(&view);
        assert_eq!(html.matches("class=\"item done\"").count(), 1);
        assert!(html.contains("done task 51"));
        assert!(html.contains("Page 2 of 2"));
        assert!(!html.contains("Offset"));
    }

    #[test]
    fn the_tasks_page_shows_a_refusal_an_undated_owned_task_and_an_empty_completed_list() {
        let mut view = sample_agenda();
        let mut task = view.entries[0].clone();
        task.kind = "Task".into();
        task.mine = true;
        task.state = "todo".into();
        task.title = "Undated chore".into();
        task.date = None;
        task.owner = Some("Tansy Prine".into());
        task.done_href = Some("/app/projects/sample-divorce/tasks/1/state".into());
        view.entries = vec![task];
        view.filters.error = Some("Choose a matter first.".into());
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Tasks));
        assert!(
            html.contains("role=\"alert\"") && html.contains("Choose a matter first."),
            "{html}"
        );
        assert!(
            html.contains("<b>No due date</b>") && html.contains("title=\"Tansy Prine\""),
            "{html}"
        );
        assert!(
            html.contains("action=\"/app/projects/sample-divorce/tasks/1/state\""),
            "{html}"
        );
        view.filters.status = Some("complete".into());
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Tasks));
        assert!(html.contains("No completed tasks."), "{html}");
    }

    #[test]
    fn home_lists_a_coming_court_date_and_checks_a_task_off_in_place() {
        let mut view = sample_agenda();
        let template = view.entries[0].clone();
        let tomorrow = view.today.succ_opt();
        view.entries = vec![
            Entry {
                kind: "Court date".into(),
                category: None,
                overdue: false,
                date: tomorrow,
                title: "Status conference".into(),
                ..template.clone()
            },
            Entry {
                kind: "Task".into(),
                category: None,
                overdue: false,
                date: tomorrow,
                title: "Serve the summons".into(),
                state: "todo".into(),
                done_href: Some("/app/projects/sample-litigation/tasks/1/state".into()),
                ..template.clone()
            },
            Entry {
                category: None,
                overdue: false,
                date: tomorrow,
                title: "Uncategorized filing".into(),
                ..template
            },
        ];
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Home));
        assert!(html.contains("Status conference"), "{html}");
        assert!(
            html.contains("name=\"next_state\" value=\"done\""),
            "{html}"
        );
        assert!(
            html.contains("aria-label=\"Mark done: Serve the summons\""),
            "{html}"
        );
        assert!(html.contains("Uncategorized filing"), "{html}");
    }

    #[test]
    fn tasks_quick_add_posts_to_the_chosen_matters_own_form_and_returns_here() {
        let mut view = sample_agenda();
        view.matters.clear();
        let none = dioxus_ssr::render_element(agenda_body(&view, Surface::Tasks));
        assert!(!none.contains("aria-label=\"Add a task\""));
        view.matters
            .push(("sample-litigation".into(), "Sample litigation".into()));
        view.matters
            .push(("sample-estate".into(), "Sample estate".into()));
        view.filters.task_project = Some("sample-estate".into());
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Tasks));
        assert!(html.contains("action=\"/app/projects/sample-estate/tasks\""));
        assert!(html.contains("name=\"matter\""));
        assert!(html.contains("name=\"_csrf\""));
        assert!(html.contains("name=\"return_to\" value=\"/app/tasks?assignee=mine\""));
    }

    #[test]
    fn deadline_view_keeps_overdue_work_separate_from_completed_work() {
        let mut view = sample_agenda();
        let mut assigned_elsewhere = view.entries[0].clone();
        assigned_elsewhere.kind = "Task".into();
        assigned_elsewhere.title = "Assigned to another timekeeper".into();
        assigned_elsewhere.mine = false;
        view.entries.push(assigned_elsewhere);
        assert!(
            !dioxus_ssr::render_element(agenda_body(&view, Surface::Tasks))
                .contains("Assigned to another timekeeper")
        );
        view.filters.assignee = Some("everyone".into());
        assert!(
            dioxus_ssr::render_element(agenda_body(&view, Surface::Tasks))
                .contains("Assigned to another timekeeper")
        );
        view.filters.assignee = None;
        assert!(
            dioxus_ssr::render_element(agenda_body(&view, Surface::Home))
                .contains("Assigned to another timekeeper")
        );
        let original_entries = view.entries.clone();
        view.entries.extend((1..=25).map(|i| Entry {
            slot: Slot::default(),
            title: format!("Synthetic deadline {i}"),
            ..original_entries[0].clone()
        }));
        view.filters.offset = Some(u64::MAX);
        let last_page = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(last_page.contains("Page 2 of 2") && last_page.contains("Synthetic deadline 25"));
        assert!(!last_page.contains("Review fixture motion"));
        view.entries = original_entries;
        let firm = Uuid::from_u128(1);
        view.firm = Some(firm);
        let overdue = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(overdue.contains(&format!("/app/deadlines?firm={firm}#deadline-proposals")));
        assert!(
            overdue.split('"').any(
                |href| href.starts_with(&format!("/app/deadlines?firm={firm}"))
                    && href.ends_with("status=week")
            ),
            "missing reminder link in {overdue}"
        );
        assert!(overdue.contains("Review fixture motion"));
        assert!(!overdue.contains("Completed fixture filing"));
        view.filters.category = Some("discovery".into());
        assert!(
            !dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines))
                .contains("Review fixture motion")
        );
        view.filters.category = None;
        view.filters.status = Some("complete".into());
        let completed = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(completed.contains("Completed fixture filing"));
        assert!(!completed.contains("Review fixture motion"));
    }

    /// The agenda reads the lawyer's matters: each deadline on its matter's clock with its owner, each task with its
    /// assignee, the matter rows on Home, and the sidebar counts; a calendar view narrows to one matter.
    #[cfg(feature = "server")]
    #[tokio::test]
    #[allow(
        clippy::too_many_lines,
        reason = "One seeded matter feeds every agenda read."
    )]
    async fn the_agenda_reads_deadlines_tasks_and_counts_for_the_lawyers_matters() {
        use crate::people::ViewerRole;
        use store::project_deadlines::NewDeadline;
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "agenda-reads").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Agenda matter").await;
            let other = seed_project_on_firm(&db, Some(firm), "Other agenda matter").await;
            for p in [&matter, &other] {
                store::projects::designate_dri(&db, p.id, lawyer, store::projects::DriSide::Lawyer)
                    .await
                    .unwrap();
            }
            store::test_support::seed_signed_onboarding(&db, matter.id, lawyer).await;
            let stranger = seed_project_on_firm(&db, Some(firm), "Unassigned active matter").await;
            store::test_support::seed_signed_onboarding(&db, stranger.id, lawyer).await;
            let deadline = |title: Option<&str>,
                            due_at: &str,
                            role: &str,
                            category: &str,
                            owner: Option<Uuid>| NewDeadline {
                project_id: matter.id,
                title: title.map(str::to_owned),
                description: None,
                due_at: due_at.into(),
                due_on: None,
                hearing: None,
                effort_minutes: None,
                authority_kind: "court_order".into(),
                authority: "Scheduling order".into(),
                source: "lawyer".into(),
                source_document_id: None,
                owner_person_id: owner,
                calendar_role: role.into(),
                category: Some(category.into()),
                internal_lead_days: Some(3),
                client_lead_days: None,
                replay_key: None,
                filing: None,
            };
            store::project_deadlines::create(
                &db,
                &deadline(
                    Some("Old answer"),
                    "2020-01-06T17:00:00Z",
                    "firm",
                    "court",
                    Some(lawyer),
                ),
            )
            .await
            .unwrap();
            store::project_deadlines::create(
                &db,
                &deadline(None, "2099-05-06T15:00:00Z", "hearing", "hearing", None),
            )
            .await
            .unwrap();
            store::tasks::create(
                &pg,
                matter.id,
                lawyer,
                &store::tasks::NewProjectTask {
                    title: "Call the client".into(),
                    body: None,
                    assignee_id: Some(lawyer),
                    due_on: NaiveDate::from_ymd_opt(2099, 1, 2),
                    filing: None,
                },
            )
            .await
            .unwrap();
            let case = store::cases::open_case(
                &db,
                &store::cases::NewCase {
                    project_id: matter.id,
                    caption: "Example v. Sample",
                    forum: Some("Superior Court of the State of California, County of Los Angeles"),
                    jurisdiction: None,
                    docket_number: None,
                    judge: None,
                    posture: "Plaintiff",
                },
            )
            .await
            .unwrap();
            store::cases::record_entry(
                &db,
                &store::cases::NewDocketEntry {
                    case_id: case.id,
                    entry_number: None,
                    kind: store::cases::EntryKind::Hearing,
                    title: "Status conference",
                    party: None,
                    filed_or_served_on: None,
                    scheduled_on: Some(
                        chrono::DateTime::parse_from_rfc3339("2099-03-04T17:00:00Z")
                            .unwrap()
                            .with_timezone(&chrono::Utc),
                    ),
                    supersedes: None,
                    document_asset_id: None,
                    notation_id: None,
                },
            )
            .await
            .unwrap();
            let proposal: store::deadline_proposals::Draft =
                serde_json::from_value(serde_json::json!({
                    "kind": "signed_order", "title": "Synthetic proposed deadline",
                    "timezone": "America/Los_Angeles", "due_on": "2099-03-10", "evidence": [],
                }))
                .unwrap();
            let proposal_id = Uuid::now_v7();
            store::deadline_proposals::stage(&pg, matter.id, proposal_id, None, &proposal)
                .await
                .unwrap();

            let view = server_harness::serve(
                ViewerRole::Admin,
                Some(lawyer),
                "mode=detailed",
                db.clone(),
                load_agenda(),
            )
            .await
            .unwrap();
            assert_eq!(view.person, Some(lawyer));
            assert_eq!(
                view.review,
                vec![(
                    matter.code.clone(),
                    matter.name.clone(),
                    "Synthetic proposed deadline".to_string(),
                    proposal_id
                )]
            );
            assert_eq!(view.matters, [(matter.code.clone(), matter.name.clone())]);
            assert_eq!(view.matter_rows.len(), 2);
            assert!(view.shell_person.is_some());
            let old = view
                .entries
                .iter()
                .find(|e| e.title == "Old answer")
                .unwrap();
            assert!(old.overdue && old.mine);
            assert_eq!(
                old.owner.as_deref(),
                view.shell_person.as_ref().map(|p| p.name.as_str())
            );
            let details = old.deadline.as_ref().unwrap();
            assert_eq!(details.internal_lead_days, Some(3));
            assert!(details
                .complete_href
                .as_deref()
                .unwrap()
                .ends_with("/complete"));
            let hearing = view
                .entries
                .iter()
                .find(|e| e.title == "Scheduling order")
                .unwrap();
            assert!(hearing.slot.needs_time && hearing.slot.minutes == Some(90));
            // The grid places and saves New York's clock; the label reads the court's beside it.
            assert_eq!(hearing.time.as_deref(), Some("11:00"));
            assert_eq!(hearing.when.as_deref(), Some("8 AM PT (11 AM ET)"));
            assert_eq!(hearing.deadline.as_ref().unwrap().owner, "Unassigned");
            assert!(
                hearing.href.starts_with(&format!(
                    "/app/projects/{}/deadlines#deadline-",
                    matter.code
                )),
                "a hearing opens in the drawer like every other deadline: {}",
                hearing.href
            );
            let court = view
                .entries
                .iter()
                .find(|e| e.kind == "Court date")
                .unwrap();
            assert_eq!(court.title, "Status conference");
            assert_eq!(court.href, format!("/app/projects/{}", matter.code));
            assert_eq!(court.date, NaiveDate::from_ymd_opt(2099, 3, 4));
            let facts = home::entry_facts(court).unwrap();
            assert!(
                facts.contains("Status conference") && facts.contains("Court docket"),
                "a docket court date opens in the drawer: {facts}"
            );
            assert!(home::entry_facts(hearing).is_none());
            let task = view.entries.iter().find(|e| e.kind == "Task").unwrap();
            assert!(task.mine && task.slot.item.as_deref().unwrap().starts_with("task:"));
            assert!(task.done_href.as_deref().unwrap().ends_with("/transition"));
            assert!(view.entries.first().unwrap().date <= view.entries.last().unwrap().date);
            let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Home));
            assert!(html.contains("Agenda matter"), "{html}");

            let calendar = server_harness::serve(
                ViewerRole::Admin,
                Some(lawyer),
                &format!("calendar={}&day=2099-05-01", matter.code),
                db.clone(),
                load_agenda_data(),
            )
            .await
            .unwrap();
            assert!(calendar
                .entries
                .iter()
                .all(|e| e.project == "Agenda matter"));
            assert!(
                calendar
                    .entries
                    .iter()
                    .any(|e| e.title == "Scheduling order"),
                "the matter filter keeps its timed hearings"
            );
            assert!(
                !calendar.calendar_unavailable,
                "a matter with no calendar reads nothing"
            );
            assert!(calendar.invitations.is_some());
            assert!(calendar.receipts.is_empty());

            let counts = workspace_counts(std::slice::from_ref(&matter))
                .await
                .unwrap();
            assert_eq!(
                (counts.overdue, counts.open_tasks, counts.unread),
                (1, 1, 0)
            );

            let firm_only = server_harness::serve(
                ViewerRole::Admin,
                Some(lawyer),
                &format!("firm={}", Uuid::nil()),
                db.clone(),
                load_agenda_data(),
            )
            .await
            .unwrap();
            assert!(firm_only.entries.is_empty() && firm_only.matters.is_empty());
            let refused = server_harness::serve(
                ViewerRole::Client,
                Some(lawyer),
                "",
                db.clone(),
                load_agenda_data(),
            )
            .await;
            assert!(refused.is_err());
            let bad_firm = server_harness::serve(
                ViewerRole::Admin,
                Some(lawyer),
                "firm=nope",
                db.clone(),
                load_agenda_data(),
            )
            .await;
            assert!(bad_firm.is_err());

            // The covering lawyer, the matter's stage and its booking page reach the agenda.
            let substitute = store::test_support::dri_person(&db).await;
            sqlx::query(
                "UPDATE project_deadlines SET owner_person_id = $2, hearing_work = jsonb_build_object('coverage', \
                 jsonb_build_array(jsonb_build_object('id', $3::uuid, 'responsible', $2::uuid, 'substitute', $4::uuid, \
                 'calendar_sequence', calendar_sequence, 'starts_at', '2099-05-06T15:00:00Z', \
                 'offered_at', '2026-12-01T00:00:00Z', 'accepted_at', '2026-12-02T00:00:00Z'))) \
                 WHERE project_id = $1 AND calendar_role = 'hearing'",
            )
            .bind(matter.id)
            .bind(lawyer)
            .bind(Uuid::now_v7())
            .bind(substitute)
            .execute(pg.pool())
            .await
            .unwrap();
            store::project_deadlines::create(
                &db,
                &deadline(None, "2099-06-06T15:00:00Z", "hearing", "hearing", None),
            )
            .await
            .unwrap();
            // An offer made for an earlier revision of a hearing covers nothing.
            sqlx::query(
                "UPDATE project_deadlines SET hearing_work = (SELECT jsonb_set(hearing_work, \
                 '{coverage,0,calendar_sequence}', '99') FROM project_deadlines \
                 WHERE project_id = $1 AND hearing_work ? 'coverage') \
                 WHERE project_id = $1 AND due_at = '2099-06-06T15:00:00Z'",
            )
            .bind(matter.id)
            .execute(pg.pool())
            .await
            .unwrap();
            sqlx::query("UPDATE project SET booking_url = 'https://calendar.example.com/book' WHERE id = $1")
                .bind(matter.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let mut discovery = None;
            for (position, label) in [(1, "Pleadings"), (2, "Discovery")] {
                discovery = Some(
                    store::case_stages::create_definition(
                        &pg,
                        firm,
                        &store::case_stages::NewStageDefinition {
                            label: label.into(),
                            position,
                            case_type: None,
                        },
                    )
                    .await
                    .unwrap(),
                );
            }
            store::case_stages::set_stage(&pg, matter.id, lawyer, discovery.unwrap().id, None)
                .await
                .unwrap();
            let staged = server_harness::serve(
                ViewerRole::Admin,
                Some(lawyer),
                "",
                db.clone(),
                load_agenda_data(),
            )
            .await
            .unwrap();
            let mut held = staged.entries.iter().filter(|e| e.slot.coverage.is_some());
            let covered = held.next().unwrap();
            assert!(held.next().is_none());
            assert!(covered.slot.coverage_released && !covered.mine);
            assert!(covered.slot.coverage.as_deref().unwrap().contains("Accepted coverage"));
            assert_eq!(staged.bookings.len(), 1);
            assert_eq!(staged.bookings[0].0, matter.name);
            let row = staged.matter_rows.iter().find(|r| r.code == matter.code).unwrap();
            assert_eq!(row.stage.as_deref(), Some("Discovery"));
            let (step, of) = row.stage_step.unwrap();
            assert!(step + 1 == of && of >= 2);

            // A hearing another lawyer covers no longer holds this lawyer's time on the matter's own calendar.
            let fake = cloud::calendar::FakeCalendar::default();
            let calendar =
                cloud::CalendarService::create_calendar(&fake, &matter.code, "America/Los_Angeles")
                    .await
                    .unwrap();
            sqlx::query("UPDATE project SET calendar_id = $2 WHERE id = $1")
                .bind(matter.id)
                .bind(&calendar.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let service: std::sync::Arc<dyn cloud::CalendarService> =
                std::sync::Arc::new(fake);
            let provider: CalendarProvider = std::sync::Arc::new(move |_| {
                let service = service.clone();
                Box::pin(async move { Some(service) })
            });
            let on_calendar = |code: String| {
                server_harness::serve_with(
                    provider.clone(),
                    ViewerRole::Admin,
                    Some(lawyer),
                    Box::leak(format!("calendar={code}&day=2099-05-01").into_boxed_str()),
                    db.clone(),
                    load_agenda_data(),
                )
            };
            let own = on_calendar(matter.code.clone()).await.unwrap();
            assert!(!own.calendar_unavailable);
            assert!(own.entries.iter().any(|entry| entry.slot.coverage_released));
            assert!(own.invitations.is_some());
            let unknown = on_calendar("no-such-matter".into()).await.unwrap();
            assert!(unknown.entries.is_empty() && unknown.invitations.is_none());
            sqlx::query("UPDATE project SET status = 'closed' WHERE id = $1")
                .bind(matter.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let closed = on_calendar(matter.code.clone()).await.unwrap();
            assert!(closed.invitations.is_none(), "a closed matter invites no one");

            // PostgreSQL holds a day without end, which no reader can place on a calendar.
            sqlx::query("UPDATE project_deadlines SET due_at = 'infinity', due_on = NULL WHERE project_id = $1")
                .bind(matter.id)
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(on_calendar(matter.code.clone()).await.is_err());
        })
        .await;
    }

    /// A calendar view reads the matter's own Google calendar through the request's provider: its events join the
    /// agenda, a private one as Busy, and it offers the events that can take guests.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn a_calendar_view_reads_the_matters_own_calendar() {
        use cloud::calendar::{CalendarEvent, EventTiming, FakeCalendar};
        use cloud::CalendarService;
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "agenda-calendar").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Calendar matter").await;
            store::projects::designate_dri(
                &db,
                matter.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let fake = FakeCalendar::default();
            let calendar = fake
                .create_calendar(&matter.code, "America/Los_Angeles")
                .await
                .unwrap();
            sqlx::query("UPDATE project SET calendar_id=$1 WHERE id=$2")
                .bind(&calendar.id)
                .bind(matter.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let start = chrono::DateTime::parse_from_rfc3339("2099-05-12T16:00:00Z").unwrap();
            fake.put_event(
                &calendar.id,
                "consult",
                CalendarEvent {
                    summary: "Client consultation".into(),
                    description: None,
                    location: None,
                    color_id: None,
                    start,
                    timing: EventTiming::Hearing(60),
                    sequence: 0,
                    cancelled: false,
                    reminder_minutes: Vec::new(),
                    private_properties: std::collections::BTreeMap::new(),
                },
            );
            let service: std::sync::Arc<dyn cloud::CalendarService> = std::sync::Arc::new(fake);
            let provider: CalendarProvider = std::sync::Arc::new(move |_| {
                let service = service.clone();
                Box::pin(async move { Some(service) })
            });
            let view = server_harness::serve_with(
                provider.clone(),
                crate::people::ViewerRole::Admin,
                Some(lawyer),
                &format!("calendar={}&day=2099-05-01", matter.code),
                db.clone(),
                load_agenda_data(),
            )
            .await
            .unwrap();
            assert!(!view.calendar_unavailable);
            let row = view
                .entries
                .iter()
                .find(|e| e.title == "Client consultation")
                .unwrap();
            assert_eq!(row.kind, "Project Calendar");
            assert!(row.time.is_some());
            let invitations = view.invitations.unwrap();
            assert_eq!(
                invitations.calendar_id.as_deref(),
                Some(calendar.id.as_str())
            );
            assert!(invitations
                .events
                .iter()
                .all(|(_, label)| label.starts_with("Client consultation")));
            let html = dioxus_ssr::render_element(agenda_body(
                &Agenda {
                    invitations: Some(invitations),
                    ..view
                },
                Surface::Calendar,
            ));
            assert!(html.contains("Staff invitations"), "{html}");

            let unreachable: CalendarProvider = std::sync::Arc::new(|_| Box::pin(async { None }));
            let down = server_harness::serve_with(
                unreachable,
                crate::people::ViewerRole::Admin,
                Some(lawyer),
                &format!("calendar={}", matter.code),
                db.clone(),
                load_agenda_data(),
            )
            .await
            .unwrap();
            assert!(down.calendar_unavailable);
        })
        .await;
    }

    /// Two calendars holding one private event show it once as Busy, and an event with no readable start is left out.
    #[cfg(feature = "server")]
    #[test]
    fn a_private_copy_hides_the_shared_title_and_a_startless_event_is_dropped() {
        let event = |id: &str, visibility: &str, summary: serde_json::Value, start: &str| {
            serde_json::from_value(serde_json::json!({
                "id": id, "iCalUID": "shared", "visibility": visibility, "summary": summary,
                "start": {"dateTime": start}, "end": {"dateTime": "2026-12-01T16:00:00Z"},
            }))
            .unwrap()
        };
        let start = "2026-12-01T15:00:00Z";
        for (visibility, label) in [
            ("default", "Consultation · 2026-12-01T15:00:00Z"),
            ("confidential", "Busy · 2026-12-01T15:00:00Z"),
        ] {
            let event = event("choice", visibility, "Consultation".into(), start);
            assert_eq!(guest_choice_label(&event), label);
        }
        let rows = calendar_rows(
            "synthetic",
            "Synthetic matter",
            vec![
                event("open", "default", "Consultation".into(), start),
                event("private", "private", "Consultation".into(), start),
                event(
                    "untitled",
                    "default",
                    serde_json::Value::Null,
                    "2026-12-01T14:00:00Z",
                ),
                event("startless", "default", "Lost".into(), "soon"),
            ],
            &std::collections::HashSet::new(),
        );
        let titles: Vec<_> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["Busy", "Calendar event"]);

        let all_day = serde_json::from_value(serde_json::json!({
            "id": "all-day", "summary": "Synthetic conference",
            "start": {"date": "2026-12-02"}, "end": {"date": "2026-12-03"},
        }))
        .unwrap();
        let row = calendar_entry("synthetic", "Synthetic matter", all_day).unwrap();
        assert_eq!(row.date, NaiveDate::from_ymd_opt(2026, 12, 2));
        assert_eq!(row.time, None);
    }

    #[cfg(feature = "server")]
    #[test]
    fn deadline_details_name_the_source_and_the_day_even_when_the_owner_is_gone() {
        let deadline = |due_on: serde_json::Value| -> store::project_deadlines::Deadline {
            serde_json::from_value(serde_json::json!({
                "id": Uuid::nil(), "project_id": Uuid::nil(), "due_at": "2026-12-02T08:00:00Z",
                "due_on": due_on, "authority_kind": "court_order", "authority": "Scheduling order",
                "source": "lawyer", "source_document_id": Uuid::from_u128(5),
                "owner_person_id": Uuid::from_u128(6), "status": "open", "calendar_role": "firm",
                "inserted_at": "2026-12-01T08:00:00Z", "updated_at": "2026-12-01T08:00:00Z",
            }))
            .unwrap()
        };
        let details = |due_on| {
            deadline_details(
                &deadline(due_on),
                "synthetic",
                Uuid::nil(),
                &std::collections::HashMap::new(),
            )
        };
        let dated = details(serde_json::json!({
            "date": "2026-12-02", "timezone": "America/Los_Angeles",
        }));
        assert_eq!(dated.owner, "Owner name unavailable");
        assert!(dated.source_href.unwrap().ends_with(&format!(
            "/synthetic/documents/{}/download",
            Uuid::from_u128(5)
        )));
        assert!(
            dated.cutoff.ends_with(" · America/Los_Angeles"),
            "{}",
            dated.cutoff
        );
        assert_eq!(
            details(serde_json::Value::Null).cutoff,
            "2026-12-02T08:00:00Z"
        );
    }

    /// A row on a matter outside the reader's scope never reaches the agenda.
    #[cfg(feature = "server")]
    #[test]
    fn tasks_and_court_dates_off_the_readers_matters_are_left_out() {
        let at = chrono::DateTime::UNIX_EPOCH;
        let task = store::tasks::ProjectTask {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            title: "Elsewhere".into(),
            body: None,
            assignee_id: None,
            due_on: None,
            due_at: None,
            state: store::tasks::TaskState::Todo,
            deadline_id: None,
            filing: None,
            resolution: None,
            blocker: None,
            inserted_at: at,
            updated_at: at,
        };
        let appearance = store::cases::Appearance {
            id: Uuid::nil(),
            case_id: Uuid::nil(),
            project_id: Uuid::nil(),
            kind: "hearing".into(),
            title: "Elsewhere".into(),
            scheduled_on: at,
        };
        let shown = task_and_court_entries(
            vec![task],
            vec![appearance],
            &std::collections::HashMap::new(),
            None,
            &std::collections::HashMap::new(),
        );
        assert!(shown.is_empty());
    }

    #[test]
    fn an_offered_range_is_kept_and_any_other_reads_as_a_week() {
        let mut view = sample_agenda();
        view.filters.mode = Some("detailed".into());
        let mut render = |range| {
            view.filters.range = range;
            dioxus_ssr::render_element(agenda_body(&view, Surface::Home))
        };
        let week = render(None);
        assert_eq!(render(Some(9)), week);
        assert_ne!(render(Some(30)), week);
    }

    /// Home lists the coming court dates with their day, and its links keep the firm and day the reader chose.
    #[test]
    fn home_shows_each_court_dates_day_and_keeps_the_chosen_firm() {
        let mut view = sample_agenda();
        let firm = Uuid::from_u128(7);
        view.filters.mode = Some("detailed".into());
        view.firm = Some(firm);
        view.filters.day = Some(view.today);
        let mut court = view.entries[0].clone();
        court.kind = "Court date".into();
        court.tone = "hearing".into();
        court.title = "Status conference".into();
        court.overdue = false;
        court.date = NaiveDate::from_ymd_opt(2026, 12, 3);
        view.entries.push(court);
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Home));
        let (_, card) = html.split_once("Court Dates</h2>").unwrap();
        assert!(card.contains(">Dec</div>") && card.contains(">3</div>"));
        assert!(html.contains(&format!("firm={firm}")));
    }

    #[test]
    fn completed_deadlines_read_newest_first_and_an_empty_owner_filter_is_ignored() {
        let mut view = sample_agenda();
        let template = view.entries[0].clone();
        view.entries = [("Earlier", 1), ("Later", 2)]
            .into_iter()
            .map(|(title, day)| {
                let mut entry = template.clone();
                entry.title = title.into();
                entry.state = "complete".into();
                entry.overdue = false;
                entry.date = NaiveDate::from_ymd_opt(2026, 11, day);
                entry
            })
            .collect();
        view.filters.status = Some("complete".into());
        view.filters.owner = Some(String::new());
        view.filters.assignee = Some("everyone".into());
        let html = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(html.find("Later").unwrap() < html.find("Earlier").unwrap());
    }
}

/// Runs a page loader as the portal does: inside a request (its query, the viewer's role, person and CSRF token) and
/// inside a Dioxus scope that holds the application store.
#[cfg(all(test, feature = "server"))]
pub(crate) mod server_harness {
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use dioxus::core::ScopeId;
    use dioxus::prelude::*;
    use uuid::Uuid;

    struct InScope<F> {
        dom: VirtualDom,
        future: Pin<Box<F>>,
    }

    impl<F: Future> Future for InScope<F> {
        type Output = F::Output;
        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
            let this = self.get_mut();
            let future = &mut this.future;
            this.dom
                .in_scope(ScopeId::ROOT, || future.as_mut().poll(cx))
        }
    }

    /// Run `future` as a request to `/?{query}` from `person` viewing as `role`.
    pub(crate) async fn serve<T>(
        role: crate::people::ViewerRole,
        person: Option<Uuid>,
        query: &str,
        db: store::application_store::ApplicationStore,
        future: impl Future<Output = T>,
    ) -> T {
        serve_with((), role, person, query, db, future).await
    }

    /// [`serve`], with one more request extension (a calendar provider, say).
    pub(crate) async fn serve_with<E: Clone + Send + Sync + 'static, T>(
        extension: E,
        role: crate::people::ViewerRole,
        person: Option<Uuid>,
        query: &str,
        db: store::application_store::ApplicationStore,
        future: impl Future<Output = T>,
    ) -> T {
        serve_at(&format!("/?{query}"), extension, role, person, db, future).await
    }

    /// `page` as the portal streams it to `person`: suspended while its loader reads, then whole.
    pub(crate) async fn render_page(
        page: fn() -> Element,
        role: crate::people::ViewerRole,
        person: Uuid,
        db: store::application_store::ApplicationStore,
    ) -> String {
        let mut dom = VirtualDom::new(page);
        dom.provide_root_context(db.clone());
        let rendered = async {
            dom.rebuild_in_place();
            dom.wait_for_suspense().await;
            dioxus_ssr::render(&dom)
        };
        serve(role, Some(person), "", db, rendered).await
    }

    /// [`serve_with`], at an explicit request path and query.
    pub(crate) async fn serve_at<E: Clone + Send + Sync + 'static, T>(
        uri: &str,
        extension: E,
        role: crate::people::ViewerRole,
        person: Option<Uuid>,
        db: store::application_store::ApplicationStore,
        future: impl Future<Output = T>,
    ) -> T {
        let (mut parts, ()) = axum::http::Request::builder()
            .uri(uri)
            .body(())
            .unwrap()
            .into_parts();
        parts.extensions.insert(extension);
        serve_parts(parts, role, person, db, future).await
    }

    /// [`serve`], at `uri` as the portal mounts it on `route`, so the page reads its path parameters.
    pub(crate) async fn serve_route<T>(
        (route, uri): (&str, &str),
        role: crate::people::ViewerRole,
        person: Option<Uuid>,
        db: store::application_store::ApplicationStore,
        future: impl Future<Output = T>,
    ) -> T {
        use tower::ServiceExt as _;
        let (send, matched) = std::sync::mpsc::channel();
        let capture = move |request: axum::extract::Request| async move {
            send.send(request.into_parts().0).unwrap();
        };
        let request = axum::http::Request::builder()
            .uri(uri)
            .body(axum::body::Body::empty())
            .unwrap();
        axum::Router::new()
            .route(route, axum::routing::get(capture))
            .oneshot(request)
            .await
            .unwrap();
        let parts = matched.recv().unwrap();
        serve_parts(parts, role, person, db, future).await
    }

    async fn serve_parts<T>(
        mut parts: axum::http::request::Parts,
        role: crate::people::ViewerRole,
        person: Option<Uuid>,
        db: store::application_store::ApplicationStore,
        future: impl Future<Output = T>,
    ) -> T {
        parts.extensions.insert(role);
        parts
            .extensions
            .insert(crate::portal_project_list::PersonId(
                person.map(|p| p.to_string()),
            ));
        parts
            .extensions
            .insert(crate::csrf::CsrfToken("synthetic-csrf".into()));
        let context = dioxus_fullstack_core::FullstackContext::new(parts);
        let dom = VirtualDom::new(VNode::empty);
        dom.provide_root_context(db);
        InScope {
            dom,
            future: Box::pin(context.scope(future)),
        }
        .await
    }
}
