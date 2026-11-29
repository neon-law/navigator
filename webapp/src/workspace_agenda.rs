//! The participating lawyer's agenda, scoped before aggregating rows or counts.
use chrono::{Datelike, Days, NaiveDate};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Surface {
    Home,
    Calendar,
    Deadlines,
    Tasks,
}
impl Surface {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Calendar => "Calendar",
            Self::Deadlines => "Deadlines",
            Self::Tasks => "Tasks",
        }
    }
    pub const fn path(self) -> &'static str {
        match self {
            Self::Home => "/app/home",
            Self::Calendar => "/app/calendar",
            Self::Deadlines => "/app/deadlines",
            Self::Tasks => "/app/tasks",
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Entry {
    date: Option<NaiveDate>,
    kind: String,
    title: String,
    project: String,
    href: String,
    state: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Filters {
    mode: Option<String>,
    day: Option<NaiveDate>,
    status: Option<String>,
    term: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Agenda {
    role: crate::people::ViewerRole,
    logo: Option<crate::components::AppLogo>,
    firms: Vec<(Uuid, String)>,
    firm: Option<Uuid>,
    today: NaiveDate,
    entries: Vec<Entry>,
    filters: Filters,
    matters: Vec<(String, String)>,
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
    let role = crate::admin_listing::require_lawyer().await?;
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
    projects.retain(|p| selected.is_none() || p.firm_id == selected);
    Ok(ProjectScope {
        role,
        firm: selected,
        firms: firms.into_iter().collect(),
        projects,
    })
}

#[server]
pub async fn load_agenda() -> Result<Agenda, ServerFnError> {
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
    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(server_error)?;
    let deadlines = store::project_deadlines::list_for_projects(&ids)
        .await
        .map_err(server_error)?;
    let tasks = store::tasks::list_for_projects(&pg, &ids)
        .await
        .map_err(server_error)?;
    let appearances = store::cases::current_appearances_for_projects(&db, &ids)
        .await
        .map_err(server_error)?;
    let mut entries = Vec::new();
    for d in deadlines {
        let Some(p) = by_id.get(&d.project_id) else {
            continue;
        };
        let date = match d.due_on {
            Some(civil) => civil.date,
            None => chrono::DateTime::parse_from_rfc3339(&d.due_at)
                .map_err(server_error)?
                .date_naive(),
        };
        entries.push(Entry {
            date: Some(date),
            kind: "Deadline".into(),
            title: d.title.unwrap_or_else(|| "Deadline".into()),
            project: p.name.clone(),
            href: format!("/app/projects/{}/deadlines", p.code),
            state: d.status,
        });
    }
    for t in tasks {
        let Some(p) = by_id.get(&t.project_id) else {
            continue;
        };
        entries.push(Entry {
            date: t.due_on,
            kind: "Task".into(),
            title: t.title,
            project: p.name.clone(),
            href: format!("/app/projects/{}/tasks", p.code),
            state: t.state.as_str().to_owned(),
        });
    }
    for a in appearances {
        let Some(p) = by_id.get(&a.project_id) else {
            continue;
        };
        entries.push(Entry {
            date: Some(a.scheduled_on.date_naive()),
            kind: "Court date".into(),
            title: a.title,
            project: p.name.clone(),
            href: format!("/app/projects/{}", p.code),
            state: "scheduled".into(),
        });
    }
    entries.sort_by(|a, b| {
        (a.date.is_none(), a.date, &a.project, &a.title).cmp(&(
            b.date.is_none(),
            b.date,
            &b.project,
            &b.title,
        ))
    });
    Ok(Agenda {
        role,
        logo: crate::app_chrome::app_logo_from_context().await,
        firms,
        firm: selected,
        today: chrono::Utc::now().date_naive(),
        entries,
        filters,
        matters: projects.into_iter().map(|p| (p.code, p.name)).collect(),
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
    let status = view.filters.status.as_deref().unwrap_or("open");
    let term = view
        .filters
        .term
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let overdue = view
        .entries
        .iter()
        .filter(|e| {
            e.kind == "Deadline" && e.state == "open" && e.date.is_some_and(|d| d < view.today)
        })
        .count();
    let open_tasks = view
        .entries
        .iter()
        .filter(|e| e.kind == "Task" && e.state != "done")
        .count();
    let mut rows = view
        .entries
        .iter()
        .filter(|e| {
            term.is_empty()
                || e.title.to_lowercase().contains(&term)
                || e.project.to_lowercase().contains(&term)
        })
        .filter(|e| match surface {
            Surface::Home => {
                !matches!(e.state.as_str(), "done" | "complete" | "cancelled")
                    && e.date
                        .is_some_and(|d| d <= view.today + chrono::Days::new(7))
            }
            Surface::Calendar => e.date.is_some() && e.state != "cancelled",
            Surface::Deadlines => {
                e.kind == "Deadline"
                    && match status {
                        "overdue" => e.state == "open" && e.date.is_some_and(|d| d < view.today),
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
        .peekable();
    let week = view
        .entries
        .iter()
        .filter(|e| {
            e.kind == "Deadline"
                && e.state == "open"
                && e.date
                    .is_some_and(|d| d >= view.today && d < view.today + Days::new(7))
        })
        .count();
    let courts = view
        .entries
        .iter()
        .filter(|e| {
            e.kind == "Court date"
                && e.date
                    .is_some_and(|d| d >= view.today && d < view.today + Days::new(14))
        })
        .count();
    let mut destinations = crate::app_chrome::app_destinations(view.role);
    for link in &mut destinations {
        link.count = match link.label.as_str() {
            "Deadlines" => Some(overdue),
            "Tasks" => Some(open_tasks),
            _ => None,
        };
        if let Some(firm) = view.firm {
            if [
                "Home",
                "Calendar",
                "Deadlines",
                "Tasks",
                "Contacts",
                "Documents",
            ]
            .contains(&link.label.as_str())
            {
                link.href.push_str(&format!("?firm={firm}"));
            }
        }
    }
    rsx! {
        document::Title { "{surface.label()} · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        crate::components::AppNavbar { main_id: "workspace-main", destinations, logo: view.logo.clone() }
        main { id: "workspace-main", tabindex: "-1", class: "nav-theme workspace-agenda",
            h1 { "{surface.label()}" }
            form { method: "get", action: surface.path(),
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
                if surface==Surface::Calendar { label { "Date" input {class: "nav-input", r#type: "date",name:"day",value:"{day}"} } }
                if surface==Surface::Deadlines {
                    label {"Status" select {class: "nav-input",name:"status",
                        for (value,label) in [("overdue","Overdue"),("week","Next 7 days"),("open","All open"),("complete","Completed")] {
                            option {value, selected:status==value,"{label}"}
                        }
                    }}
                }
                if surface!=Surface::Home { label {"Search" input {class: "nav-input",name:"term",value:"{term}"} } }
                button { class: "nav-btn nav-btn--secondary", "Apply" }
            }
            if surface == Surface::Home {
                dl { class: "billing-dashboard-metrics",
                    div { dt { "Overdue deadlines" } dd { "{overdue}" } }
                    div { dt { "Due this week" } dd { "{week}" } }
                    div { dt { "Court dates in 14 days" } dd { "{courts}" } }
                    if mode=="detailed" {
                        div { dt { "Open tasks" } dd { "{open_tasks}" } }
                        div { dt { "My matters" } dd { "{view.matters.len()}" } }
                    }
                }
                h2 { "Agenda" }
            }
            if surface==Surface::Calendar && mode!="agenda" {
                {calendar_grid(day,mode=="week",rows.collect())}
            } else {
            if rows.peek().is_none() { p { "No matching items." } }
            ul { class: "workspace-agenda__list",
                for row in rows { li {
                    span { "{row.kind} · {row.project}" }
                    a { href: "{row.href}", "{row.title}" }
                    span { "{row.date.map_or_else(|| String::from(\"No due date\"), |d| d.to_string())} · {row.state}" }
                } }
            }
            }
            if surface==Surface::Home {
                h2 { "My matters" }
                ul {class: "workspace-matters", for (code,name) in &view.matters {
                    li {a {href:"/app/projects/{code}", "{name}"}}
                }}
            }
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
        div {class: "workspace-calendar",
            for offset in 0..span {
                if let Some(date) = start.checked_add_days(Days::new(offset)) {
                    section {class: "workspace-calendar__day", aria_label:"{date}",
                        time { datetime: "{date}",
                            span { aria_hidden: "true", {date.format("%a %d").to_string()} }
                            span { class: "nav-visually-hidden", {date.format("%A, %B %-d, %Y").to_string()} }
                        }
                        if let Some(events) = by_day.get(&date) {
                            for event in events {a {href:"{event.href}","{event.title}"}}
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deadline_view_keeps_overdue_work_separate_from_completed_work() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
        let pending = Entry {
            date: today.pred_opt(),
            kind: "Deadline".into(),
            title: "Review fixture motion".into(),
            project: "Sample litigation".into(),
            href: "/app/projects/sample-litigation/deadlines".into(),
            state: "open".into(),
        };
        let finished = Entry {
            title: "Completed fixture filing".into(),
            state: "complete".into(),
            ..pending.clone()
        };
        let mut view = Agenda {
            role: crate::people::ViewerRole::Lawyer,
            logo: None,
            firms: Vec::new(),
            firm: None,
            today,
            entries: vec![pending, finished],
            matters: Vec::new(),
            filters: Filters {
                status: Some("overdue".into()),
                ..Default::default()
            },
        };
        let overdue = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(overdue.contains("Review fixture motion"));
        assert!(!overdue.contains("Completed fixture filing"));
        view.filters.status = Some("complete".into());
        let completed = dioxus_ssr::render_element(agenda_body(&view, Surface::Deadlines));
        assert!(completed.contains("Completed fixture filing"));
        assert!(!completed.contains("Review fixture motion"));
    }
}
