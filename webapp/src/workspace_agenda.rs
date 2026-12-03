//! The participating lawyer's agenda, scoped before aggregating rows or counts.
use chrono::{Datelike, Days, NaiveDate};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod calendar;
mod deadlines;
mod home;
pub use home::MatterRow;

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
    let (path, query) = candidate.split_once('?').unwrap_or((candidate, ""));
    let surface = [
        Surface::Home,
        Surface::Calendar,
        Surface::Deadlines,
        Surface::Tasks,
    ]
    .iter()
    .any(|s| s.path() == path);
    let matter = path.starts_with("/app/projects/") && !path.contains("//");
    let clean = !candidate.contains(['\\', '#']) && !query.contains("//");
    ((surface || matter) && clean).then_some(candidate)
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Entry {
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
    /// Who the item belongs to: a deadline's owner or a task's assignee.
    #[serde(default)]
    owner: Option<String>,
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

impl Entry {
    fn appears_on_calendar(&self) -> bool {
        self.kind != "Task" && self.date.is_some() && self.state != "cancelled"
    }

    fn link_title(&self) -> std::borrow::Cow<'_, str> {
        match self
            .category
            .as_deref()
            .filter(|category| !category.is_empty())
        {
            Some(category) => format!(
                "{} · {}",
                crate::project_deadlines::category_label(category),
                self.title
            )
            .into(),
            None => self.title.as_str().into(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Filters {
    calendar: Option<String>,
    category: Option<String>,
    task_project: Option<String>,
    kind: Option<String>,
    page: Option<usize>,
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
    if let Some(code) = filters.calendar.as_deref().filter(|code| !code.is_empty()) {
        let matter_path = format!("/app/projects/{code}");
        entries.retain(|entry| {
            entry.href == matter_path
                || entry
                    .href
                    .strip_prefix(&matter_path)
                    .is_some_and(|tail| tail.starts_with('/'))
        });
        if let Some(project) = projects
            .iter()
            .find(|p| p.code == code && p.calendar_id.is_some())
        {
            let day = filters
                .day
                .unwrap_or_else(|| chrono::Utc::now().date_naive());
            let read = project_calendar_entries(project, day);
            match tokio::time::timeout(std::time::Duration::from_secs(8), read).await {
                Ok(Some(events)) => entries.extend(events),
                _ => calendar_unavailable = true,
            }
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
        matters: projects.into_iter().map(|p| (p.code, p.name)).collect(),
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
        .map(|person| crate::redesign::ShellPerson {
            name: person.name,
            role: role_label(role).into(),
        }))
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
    let owners = deadline_owner_names(db, &deadlines).await?;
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
    let mut entries = Vec::new();
    for d in deadlines {
        let Some(p) = by_id.get(&d.project_id) else {
            continue;
        };
        let (date, past_cutoff) =
            deadline_timing(&d.due_at, d.due_on.as_ref().map(|day| day.date), now)?;
        let time = match &d.due_on {
            Some(day) => day.cutoff.map(|t| t.format("%H:%M").to_string()),
            None => chrono::DateTime::parse_from_rfc3339(&d.due_at)
                .ok()
                .map(|at| at.format("%H:%M").to_string()),
        };
        let owner = d.owner_person_id.and_then(|id| owners.get(&id).cloned());
        let title = deadline_title(
            d.title.as_deref(),
            d.description.as_deref(),
            &d.authority,
            d.category.as_deref(),
        );
        entries.push(Entry {
            overdue: d.status == store::project_deadlines::STATUS_OPEN && past_cutoff,
            mine: actor.is_some() && actor == d.owner_person_id,
            date: Some(date),
            kind: "Deadline".into(),
            deadline: Some(DeadlineDetails {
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
                authority: d.authority,
                authority_kind: crate::project_deadlines::authority_kind_label(&d.authority_kind)
                    .into(),
                source_href: d
                    .source_document_id
                    .map(|id| format!("/app/projects/{}/documents/{id}/download", p.code)),
                cutoff: d.due_on.map_or(d.due_at, |day| match day.cutoff {
                    Some(_) => day.display_date(),
                    None => format!("{} · {}", day.display_date(), day.timezone),
                }),
                awaiting_review: d.calendar_review_pending,
                complete_href: Some(format!(
                    "/app/api/projects/{}/deadlines/{}/complete",
                    p.id, d.id
                )),
                internal_lead_days: d.internal_lead_days,
                client_lead_days: d.client_lead_days,
            }),
            category: d.category,
            title,
            project: p.name.clone(),
            href: format!("/app/projects/{}/deadlines", p.code),
            state: d.status,
            done_href: None,
            time,
            owner,
        });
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
            overdue: false,
            mine: actor.is_some() && actor == t.assignee_id,
            date: t.due_on,
            kind: "Task".into(),
            deadline: None,
            category: None,
            owner: t.assignee_id.and_then(|id| assignees.get(&id).cloned()),
            title: t.title,
            project: p.name.clone(),
            href: format!("/app/projects/{}/tasks", p.code),
            state: t.state.as_str().to_owned(),
            done_href: Some(format!(
                "/app/projects/{}/tasks/{}/transition",
                p.code, t.id
            )),
            time: None,
        });
    }
    for a in appearances {
        let Some(p) = by_id.get(&a.project_id) else {
            continue;
        };
        entries.push(Entry {
            overdue: false,
            mine: true,
            date: Some(a.scheduled_on.date_naive()),
            kind: "Court date".into(),
            deadline: None,
            category: None,
            title: a.title,
            project: p.name.clone(),
            href: format!("/app/projects/{}", p.code),
            state: "scheduled".into(),
            done_href: None,
            time: None,
            owner: None,
        });
    }
    entries
}

#[cfg(feature = "server")]
async fn project_calendar_entries(
    project: &store::projects::Project,
    day: NaiveDate,
) -> Option<Vec<Entry>> {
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
    Some(calendar_rows(&project.code, &project.name, events))
}

#[cfg(feature = "server")]
fn calendar_rows(
    code: &str,
    name: &str,
    events: Vec<cloud::calendar::ProjectCalendarEvent>,
) -> Vec<Entry> {
    let mut rows = Vec::<Entry>::new();
    let mut occurrences = std::collections::HashMap::new();
    let mut intervals = std::collections::BTreeMap::new();
    for event in events {
        let timed = |value: &cloud::calendar::ProjectCalendarEventTime| {
            chrono::DateTime::parse_from_rfc3339(value.date_time.as_deref()?).ok()
        };
        // A recurring event shares an iCalUID across occurrences. A moved time
        // stays visible until the lawyer resolves the conflicting records.
        let interval = timed(&event.start)
            .zip(timed(&event.end))
            .filter(|(start, end)| start < end);
        let busy = event.transparency.as_deref() != Some("transparent");
        let key = event
            .ical_uid
            .clone()
            .filter(|uid| !uid.is_empty())
            .zip(interval);
        let private = matches!(
            event.visibility.as_deref(),
            Some("private" | "confidential")
        );
        let Some(row) = calendar_entry(code, name, event) else {
            continue;
        };
        if let Some(key) = key {
            match occurrences.entry(key) {
                std::collections::hash_map::Entry::Occupied(existing) => {
                    if let Some(interval) = interval.filter(|_| busy) {
                        intervals.insert(*existing.get(), interval);
                    }
                    if private {
                        rows[*existing.get()] = row;
                    }
                    continue;
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(rows.len());
                }
            }
        }
        if let Some(interval) = interval.filter(|_| busy) {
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
        match (overlap, adjacent) {
            (true, true) => rows[row].state = "Overlapping commitment · Zero-minute buffer".into(),
            (true, false) => rows[row].state = "Overlapping commitment".into(),
            (false, true) => rows[row].state = "Zero-minute buffer".into(),
            (false, false) => {}
        }
        latest_end = Some(latest_end.map_or(end, |prior| std::cmp::max(prior, end)));
        ends.insert(end);
    }
    rows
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
        overdue: false,
        mine: false,
        date: Some(date),
        kind: "Project Calendar".into(),
        deadline: None,
        category: None,
        title,
        project: name.into(),
        href: format!("/app/projects/{code}"),
        state: "scheduled".into(),
        done_href: None,
        time,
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

#[allow(
    clippy::too_many_lines,
    reason = "The four agenda views share one Dioxus layout and filter form."
)]
fn agenda_body(view: &Agenda, surface: Surface) -> Element {
    let day = view.filters.day.unwrap_or(view.today);
    let mode = view
        .filters
        .mode
        .as_deref()
        .unwrap_or(if surface == Surface::Calendar {
            "month"
        } else {
            "focused"
        });
    let everyone = view.filters.assignee.as_deref().map_or(
        matches!(surface, Surface::Home | Surface::Deadlines),
        |selection| selection == "everyone",
    );
    let range = view
        .filters
        .range
        .filter(|days| [7, 14, 30].contains(days))
        .unwrap_or(7);
    let status = view.filters.status.as_deref().unwrap_or("open");
    let term = view
        .filters
        .term
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let scoped = view
        .entries
        .iter()
        .filter(|e| surface == Surface::Calendar || everyone || e.mine);
    let overdue = scoped.clone().filter(|e| e.overdue).count();
    let open_tasks = scoped
        .clone()
        .filter(|e| e.kind == "Task" && e.state != "done")
        .count();
    let kind = view.filters.kind.as_deref().unwrap_or("");
    let category = view.filters.category.as_deref().unwrap_or("");
    let categories: std::collections::BTreeSet<_> = scoped
        .clone()
        .filter_map(|e| e.category.as_deref())
        .collect();
    let rows = scoped
        .clone()
        .filter(|e| {
            term.is_empty()
                || e.title.to_lowercase().contains(&term)
                || e.project.to_lowercase().contains(&term)
        })
        .filter(|e| match surface {
            Surface::Home => {
                (mode != "detailed" || kind.is_empty() || e.kind == kind)
                    && !matches!(e.state.as_str(), "done" | "complete" | "cancelled")
                    && e.date
                        .is_some_and(|d| d <= view.today + chrono::Days::new(range))
            }
            Surface::Calendar => e.appears_on_calendar(),
            Surface::Deadlines => {
                e.kind == "Deadline"
                    && view
                        .filters
                        .due_by
                        .is_none_or(|cutoff| e.date.is_some_and(|date| date <= cutoff))
                    && (category.is_empty() || e.category.as_deref() == Some(category))
                    && match status {
                        "overdue" => e.overdue,
                        "week" => {
                            e.state == "open"
                                && e.date.is_some_and(|d| {
                                    d >= view.today && d < view.today + Days::new(7)
                                })
                        }
                        "complete" => e.state == "complete",
                        _ => e.state == "open",
                    }
            }
            Surface::Tasks => e.kind == "Task",
        })
        .collect::<Vec<_>>();
    let week = scoped
        .clone()
        .filter(|e| {
            e.kind == "Deadline"
                && e.state == "open"
                && e.date
                    .is_some_and(|d| d >= view.today && d < view.today + Days::new(7))
        })
        .count();
    let court_dates: Vec<_> = scoped
        .clone()
        .filter(|e| {
            e.kind == "Court date"
                && e.date
                    .is_some_and(|d| d >= view.today && d < view.today + Days::new(14))
        })
        .collect();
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
    let assignee_query = if everyone { "" } else { "&assignee=mine" };
    let firm_query = view
        .firm
        .map_or_else(String::new, |id| format!("&firm={id}"));
    let pages = rows.len().div_ceil(25).max(1);
    let page = view.filters.page.unwrap_or(1).clamp(1, pages);
    let next_deadlines = scoped
        .clone()
        .filter(|e| {
            e.kind == "Deadline" && e.state == "open" && e.date.is_some_and(|d| d >= view.today)
        })
        .fold(std::collections::BTreeMap::new(), |mut by_matter, entry| {
            by_matter.entry(&entry.href).or_insert(entry);
            by_matter
        });
    if surface == Surface::Home {
        let alerts = overdue + view.review.len();
        return rsx! {
            document::Title { "{surface.label()} · Navigator" }
            if view.person.is_some() {
                document::Script { src: "/public/js/workspace-home.js", defer: true }
            }
            crate::redesign::Shell {
                destinations,
                active: "Home",
                logo: view.logo.clone(),
                person: view.shell_person.clone(),
                firms: crate::redesign::ShellFirms { firms: view.firms.clone(), selected: view.firm, path: surface.path().into() },
                alerts,
                div { id: "workspace-filters", "data-home-person": view.person.map(|id| id.to_string()),
                    {home::home(view, mode, everyone, range, kind)}
                }
            }
        };
    }
    if surface == Surface::Deadlines {
        return rsx! {
            document::Title { "Deadlines · Navigator" }
            crate::redesign::Shell {
                destinations,
                active: "Deadlines",
                logo: view.logo.clone(),
                person: view.shell_person.clone(),
                firms: crate::redesign::ShellFirms { firms: view.firms.clone(), selected: view.firm, path: surface.path().into() },
                alerts: overdue + view.review.len(),
                {deadlines::deadlines(view)}
            }
        };
    }
    if surface == Surface::Calendar {
        return rsx! {
            document::Title { "Calendar · Navigator" }
            crate::redesign::Shell {
                destinations,
                active: "Calendar",
                logo: view.logo.clone(),
                person: view.shell_person.clone(),
                firms: crate::redesign::ShellFirms { firms: view.firms.clone(), selected: view.firm, path: surface.path().into() },
                alerts: overdue + view.review.len(),
                {calendar::calendar(view)}
            }
        };
    }
    rsx! {
        document::Title { "{surface.label()} · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        if surface == Surface::Home && view.person.is_some() {
            document::Script { src: "/public/js/workspace-home.js", defer: true }
        }
        crate::components::AppNavbar { main_id: "workspace-main", destinations, logo: view.logo.clone() }
        main { id: "workspace-main", tabindex: "-1", class: "nav-theme workspace-agenda",
            header { class: "workspace-heading",
                h1 { "{surface.label()}" }
                if surface==Surface::Home { time { datetime: "{view.today}", {view.today.format("%A, %B %-d, %Y").to_string()} } }
            }
            form { id: "workspace-filters", "data-home-person": if surface == Surface::Home { view.person.map(|id| id.to_string()) }, aria_label: "{surface.label()} filters", method: "get", action: surface.path(),
                label { "Firm" select { class: "nav-input", name: "firm",
                    option { value: "", "All my Firms" }
                    for (id,name) in &view.firms { option { value: "{id}", selected: view.firm == Some(*id), "{name}" } }
                } }
                if matches!(surface,Surface::Home | Surface::Calendar) {
                    label { "View" select {class: "nav-input",name:"mode",
                        for option in if surface==Surface::Home {&["focused","detailed"][..]} else {&["month","week","agenda"][..]} {
                            option {value:*option, selected: mode == *option, "{option}"}
                        }
                    }}
                }
                if matches!(surface, Surface::Home | Surface::Tasks | Surface::Deadlines) {
                    label { "Show" select { class: "nav-select", name: "assignee",
                        option { value: "mine", selected: !everyone, "Assigned to me" }
                        option { value: "everyone", selected: everyone, "All items on my matters" }
                    } }
                }
                if surface==Surface::Home && mode=="detailed" {
                    label { "Item type" select { class: "nav-select", name: "kind",
                        option { value:"", "All item types" }
                        for label in ["Court date", "Deadline", "Task"] { option {value:label,selected:kind==label,"{label}"} }
                    } }
                    label { "Agenda range" select { class: "nav-select", name: "range",
                        for days in [7, 14, 30] { option { value: "{days}", selected: range==days, "{days} days" } }
                    } }
                }
                if surface==Surface::Calendar {
                    label { "Project Calendar" select { class: "nav-select", name:"calendar",
                        option { value:"", "All matter dates" }
                        for (code,name) in &view.matters { option { value:"{code}", selected:view.filters.calendar.as_ref()==Some(code), "{name}" } }
                    }}
                }
                if surface==Surface::Calendar { label { "Date" input {class: "nav-input", r#type: "date",name:"day",value:"{day}"} } }
                if surface==Surface::Deadlines {
                    label { "Due by" input { class: "nav-input", r#type: "date", name: "due_by", value: view.filters.due_by.map(|date| date.to_string()) } }
                    label { "Category" select {class: "nav-select", name:"category", option {value:"", "All categories"}
                        for value in categories { option {value, selected:category==value, {crate::project_deadlines::category_label(value)} } }
                    } }
                    label {"Status" select {class: "nav-input",name:"status",
                        for (value,label) in [("overdue","Overdue"),("week","Next 7 days"),("open","All open"),("complete","Completed")] {
                            option {value, selected:status==value,"{label}"}
                        }
                    }}
                }
                if surface!=Surface::Home { label {"Search" input {class: "nav-input",name:"term",value:"{term}"} } }
                button { class: "nav-btn nav-btn--secondary", "Apply" }
            }
            if surface == Surface::Calendar {
                section {id: "book-meeting", h2 {"Book a meeting"}
                    if view.bookings.is_empty() { p {"No booking link is configured for these matters."} }
                    else { ul {for (name, url) in &view.bookings {li {a {href:"{url}", "Book a meeting for {name}"}}}} }
                }
            }
            if surface == Surface::Calendar && view.calendar_unavailable {
                p { role: "status", "The Project Calendar could not be read. Recorded matter dates are shown." }
            }
            if surface == Surface::Deadlines || (surface == Surface::Home && !view.review.is_empty()) {
                section { id: "deadline-proposals", h2 { "Deadline Proposals awaiting review" }
                    if view.review.is_empty() { p { "No proposals awaiting review." } }
                    ul { for (code, matter, title, id) in &view.review {
                        li { a { href: "/app/projects/{code}/deadlines?review=court-dates&proposal={id}", "{title} · {matter}" } }
                    } }
                }
            }
            if surface == Surface::Home {
                dl { class: "billing-dashboard-metrics",
                    div { dt { a { href: "/app/deadlines?status=overdue{assignee_query}{firm_query}", "Overdue deadlines" } } dd { "{overdue}" } }
                    div { dt { a { href: "/app/deadlines?status=week{assignee_query}{firm_query}", "Due this week" } } dd { "{week}" } }
                    div { dt { "Court dates in 14 days" } dd { "{court_dates.len()}" } }
                    if mode=="detailed" {
                        div { dt { "Open tasks" } dd { "{open_tasks}" } }
                        div { dt { "My matters" } dd { "{view.matters.len()}" } }
                    }
                }
                div { class: "workspace-hub",
                    section { class: "workspace-card", h2 { "Agenda" } {agenda_list(&rows, None)} }
                    section { class: "workspace-card",
                        h2 { "My matters" }
                        ul { class: "workspace-matters", for (code, name) in &view.matters {
                            li { a { href: "/app/projects/{code}", "{name}" }
                                if let Some(next) = next_deadlines.get(&format!("/app/projects/{code}/deadlines")) {
                                    p { "Next deadline · {next.date.unwrap_or(view.today)} · {next.title}" }
                                }
                            }
                        }}
                    }
                }
                if mode=="detailed" {
                    {activity_receipts(&view.receipts)}
                    {calendar_grid(day, false, scoped.filter(|entry| entry.appears_on_calendar()).collect())}
                    section { class: "workspace-card", h2 { "Court dates in the next 14 days" } {agenda_list(&court_dates, None)} }
                }
            } else if surface==Surface::Calendar && mode!="agenda" {
                {calendar_grid(day,mode=="week",rows)}
            } else if matches!(surface, Surface::Tasks | Surface::Deadlines) {
                if surface == Surface::Tasks {
                    {task_entry_form(view)}
                    {task_groups(&rows[(page-1)*25..(page*25).min(rows.len())], view.today)}
                } else { {agenda_list(&rows[(page-1)*25..(page*25).min(rows.len())], Some(&view.csrf))} }
                if pages > 1 {
                    nav { aria_label: "Results pages",
                        if page > 1 { button { class: "nav-btn nav-btn--secondary", form: "workspace-filters", name: "page", value: "{page-1}", "Previous page" } }
                        span { "Page {page} of {pages}" }
                        if page < pages { button { class: "nav-btn nav-btn--secondary", form: "workspace-filters", name: "page", value: "{page+1}", "Next page" } }
                    }
                }
            } else {
                {agenda_list(&rows, None)}
            }
        }
    }
}

/// Pick the matter before exposing its native, participation-checked task form.
fn task_entry_form(view: &Agenda) -> Element {
    let selected = view
        .matters
        .iter()
        .find(|(code, _)| Some(code) == view.filters.task_project.as_ref());
    rsx! {
        if !view.matters.is_empty() {
            section { id: "new-task", h2 { "Add a task" }
                form { method: "get", action: "/app/tasks#new-task", aria_label: "Choose a matter for a task",
                    if let Some(firm) = view.firm { input { r#type: "hidden",name: "firm",value: "{firm}" } }
                    label { "Matter" select { name: "task_project", class: "nav-select", required: true,
                        option { value: "", "Choose a matter" }
                        for (code, name) in &view.matters { option { value: "{code}",selected: Some(code)==view.filters.task_project.as_ref(),"{name}" } }
                    } }
                    button { class: "nav-btn nav-btn--secondary", "Choose matter" }
                }
                if let Some((code, name)) = selected {
                    form { method: "post", action: "/app/projects/{code}/tasks", aria_label: "Add a task to {name}",
                        input { r#type: "hidden",name: "_csrf",value: "{view.csrf}" }
                        if let Some(actor) = view.person { input { r#type: "hidden",name: "assignee_id",value: "{actor}" } }
                        label { "Title" input { class: "nav-input",name: "title",required: true } }
                        label { "Due date" input { class: "nav-input",r#type: "date",name: "due_on" } }
                        button { class: "nav-btn nav-btn--primary", "Add task to {name}" }
                    }
                }
            }
        }
    }
}

fn task_groups(rows: &[&Entry], today: NaiveDate) -> Element {
    if rows.is_empty() {
        return agenda_list(rows, None);
    }
    let mut groups: [Vec<&Entry>; 6] = Default::default();
    for &row in rows {
        let index = match (row.state.as_str(), row.date) {
            ("done", _) => 5,
            (_, None) => 4,
            (_, Some(date)) if date < today => 0,
            (_, Some(date)) if date == today => 1,
            (_, Some(date)) if date.signed_duration_since(today).num_days() < 7 => 2,
            _ => 3,
        };
        groups[index].push(row);
    }
    let headings = [
        "Overdue",
        "Today",
        "Next 7 days",
        "Later",
        "No due date",
        "Completed",
    ];
    rsx! { for (heading, group) in headings.into_iter().zip(groups) {
        if !group.is_empty() { section { h2 { "{heading}" } {agenda_list(&group, None)} } }
    } }
}

fn agenda_list(rows: &[&Entry], deadline_csrf: Option<&str>) -> Element {
    rsx! {
        if rows.is_empty() { p { "No matching items." } }
        ul { class: "workspace-agenda__list",
            for row in rows { li {
                span { "{row.kind} · {row.project}" }
                a { href: "{row.href}", {row.link_title().as_ref()} }
                span { "{row.date.map_or_else(|| String::from(\"No due date\"), |d| d.to_string())} · {row.state}" }
                if let Some(deadline) = &row.deadline {
                    details { summary { "Deadline details for {row.title}" }
                        p { "Owner · {deadline.owner}" }
                        p { "Estimated work · {deadline.effort_minutes} min" }
                        p { "{deadline.authority_kind} · {deadline.cutoff}" }
                        if deadline.awaiting_review { p { "Awaiting lawyer review" } }
                        if !deadline.authority.is_empty() { p { "{deadline.authority}" } }
                        if let Some(href) = &deadline.source_href { a { href, "Open source document" } }
                    }
                    if row.state == "open" {
                        if let (Some(action), Some(csrf)) = (&deadline.complete_href, deadline_csrf) {
                            form { method: "post", action,
                                input { r#type: "hidden", name: "_csrf", value: csrf }
                                button {
                                    r#type: "submit", class: "nav-btn nav-btn--secondary",
                                    aria_label: "Mark complete: {row.title} · {row.project}",
                                    "Mark complete"
                                }
                            }
                        }
                    }
                }
            } }
        }
    }
}

fn calendar_grid(day: NaiveDate, week: bool, rows: Vec<&Entry>) -> Element {
    let first = if week {
        day
    } else {
        day.with_day(1).unwrap_or(day)
    };
    let Some(start) =
        first.checked_sub_days(Days::new(u64::from(first.weekday().num_days_from_monday())))
    else {
        return rsx! {};
    };
    let span = if week { 7 } else { 42 };
    let mut by_day = std::collections::BTreeMap::<_, Vec<_>>::new();
    for entry in rows {
        if let Some(date) = entry.date {
            by_day.entry(date).or_default().push(entry);
        }
    }
    rsx! {
        h2 { {day.format("%B %Y").to_string()} }
        ul { class: "workspace-calendar", aria_label: "Calendar days",
            for offset in 0..span {
                if let Some(date) = start.checked_add_days(Days::new(offset)) {
                    li { class: "workspace-calendar__day",
                        time { datetime: "{date}",
                            span { aria_hidden: "true", {date.format("%a %d").to_string()} }
                            span { class: "nav-visually-hidden", {date.format("%A, %B %-d, %Y").to_string()} }
                        }
                        if let Some(events) = by_day.get(&date) {
                            for event in events {
                                a {href:"{event.href}",{event.link_title().as_ref()}}
                                if event.kind == "Project Calendar" && event.state != "scheduled" {
                                    span { "{event.state}" }
                                }
                            }
                        }
                    }
                }
            }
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
    use super::*;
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
        let rows = calendar_rows("synthetic", "Synthetic matter", events);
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

    #[test]
    fn the_week_calendar_names_each_day_across_month_boundaries() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let html = dioxus_ssr::render_element(calendar_grid(day, true, Vec::new()));
        assert_eq!(html.matches("<li ").count(), 7);
        assert!(html.contains("Monday, November 30, 2026"));
        assert!(html.contains("Sunday, December 6, 2026"));
    }

    pub(super) fn sample_agenda() -> Agenda {
        let today = NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
        let pending = Entry {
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
            owner: None,
        };
        let finished = Entry {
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
            "due_by": view.today, "page": 2
        }))
        .unwrap();
        let template = view.entries[0].clone();
        view.entries.extend((1..=25).map(|i| Entry {
            date: Some(view.today),
            title: format!("Due on cutoff {i}"),
            ..template.clone()
        }));
        view.entries.push(Entry {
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
    fn task_entry_uses_only_a_selected_participating_matters_existing_form() {
        let mut view = sample_agenda();
        view.matters
            .push(("sample-litigation".into(), "Sample litigation".into()));
        view.filters.task_project = Some("outside".into());
        let unavailable = dioxus_ssr::render_element(task_entry_form(&view));
        assert!(!unavailable.contains("method=\"post\""));
        view.filters.task_project = Some("sample-litigation".into());
        let available = dioxus_ssr::render_element(task_entry_form(&view));
        assert!(available.contains("action=\"/app/projects/sample-litigation/tasks\""));
        assert!(available.contains("name=\"_csrf\""));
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
            title: format!("Synthetic deadline {i}"),
            ..original_entries[0].clone()
        }));
        view.filters.page = Some(usize::MAX);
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
            "missing reminder link in {:?}",
            overdue
                .split('"')
                .filter(|text| text.contains("status=week"))
                .collect::<Vec<_>>()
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
}
