//! Firm billing landing and shared Finances navigation.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

pub const PATH: &str = "/app/portal";

#[derive(Clone, Deserialize, Serialize)]
pub struct Dashboard {
    clerk: bool,
    role: crate::people::ViewerRole,
    pending: Vec<Pending>,
    request_id: uuid::Uuid,
    timekeeper: Option<uuid::Uuid>,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
    day: chrono::NaiveDate,
    minutes: i64,
    today_minutes: i64,
    week_minutes: i64,
    recent: Vec<RecentEntry>,
    work_in_progress: i64,
    outstanding: i64,
    csrf: String,
    timer: Option<String>,
    flash: Option<String>,
    error: Option<String>,
    projects: Vec<Matter>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Pending {
    project: uuid::Uuid,
    code: String,
    matter: String,
    id: uuid::Uuid,
    day: chrono::NaiveDate,
    minutes: i32,
    narrative: String,
    source: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct Matter {
    code: String,
    name: String,
    minutes: i64,
}

#[derive(Clone, Deserialize, Serialize)]
struct RecentEntry {
    matter_code: String,
    matter_name: String,
    day: chrono::NaiveDate,
    description: String,
    minutes: i32,
}

#[server]
#[allow(clippy::too_many_lines)] // Scope and load the firm billing view in one place.
pub async fn dashboard() -> Result<Dashboard, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use chrono::Datelike;
    use dioxus_fullstack_core::FullstackContext;

    #[derive(Deserialize)]
    struct Dates {
        start: Option<chrono::NaiveDate>,
        end: Option<chrono::NaiveDate>,
        flash: Option<String>,
        error: Option<String>,
    }

    let role = crate::admin_listing::require_firm_person().await?;
    let clerk = role == crate::people::ViewerRole::Clerk;
    let actor = crate::admin_listing::injected_person_id().await;
    let day = chrono::Utc::now().date_naive();
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Dates>, _>().await?;
    let start = query.start.or_else(|| day.with_day(1)).unwrap_or(day);
    let end = query.end.unwrap_or(day);
    if !(0..=366).contains(&(end - start).num_days()) {
        return Err(ServerFnError::new("Choose a date range of up to one year."));
    }
    let mut view = Dashboard {
        clerk,
        role,
        pending: Vec::new(),
        request_id: uuid::Uuid::now_v7(),
        timekeeper: actor,
        start,
        end,
        day,
        minutes: 0,
        today_minutes: 0,
        week_minutes: 0,
        recent: Vec::new(),
        work_in_progress: 0,
        outstanding: 0,
        csrf: String::new(),
        timer: None,
        flash: query.flash,
        error: query.error,
        projects: Vec::new(),
    };
    if clerk {
        return Ok(view);
    }
    let db = consume_context::<store::application_store::ApplicationStore>();
    let brand = crate::app_chrome::request_brand().await;
    let mut projects = store::access::visible_lawyer_projects_for_brand(
        &db,
        actor,
        crate::lawyer_dashboard::store_role(role),
        brand.as_str(),
    )
    .await
    .map_err(server_error)?;
    projects.sort_by(|a, b| (&a.name, &a.code).cmp(&(&b.name, &b.code)));
    let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(server_error)?;
    let axum::Extension(csrf) =
        FullstackContext::extract::<axum::Extension<crate::csrf::CsrfToken>, _>().await?;
    view.csrf = csrf.0;
    view.work_in_progress = store::time_entries::wip_totals(&pg, &ids)
        .await
        .map_err(server_error)?
        .into_iter()
        .map(|(_, total)| total)
        .sum();
    view.outstanding = store::matter_invoices::for_projects(&db, &ids)
        .await
        .map_err(server_error)?
        .iter()
        .map(store::matter_invoices::MatterInvoice::balance_due_cents)
        .sum();
    if let Some(actor) = actor {
        view.timer = store::timers::running_for_person(&pg, actor)
            .await
            .map_err(server_error)?
            .and_then(|timer| {
                projects
                    .iter()
                    .find(|project| project.id == timer.project_id)
            })
            .map(|project| project.code.clone());
    }
    for project in &projects {
        let rows = store::time_proposals::list(
            &pg,
            project.id,
            Some(store::time_proposals::StatusFilter::PendingReview),
        )
        .await
        .map_err(server_error)?;
        view.pending.extend(
            rows.into_iter()
                .filter(|r| Some(r.timekeeper_id) == actor)
                .map(|r| Pending {
                    project: project.id,
                    code: project.code.clone(),
                    matter: project.name.clone(),
                    id: r.id,
                    day: r.performed_on,
                    minutes: r.minutes,
                    narrative: r.narrative,
                    source: r.source,
                }),
        );
    }
    let week = day - chrono::Days::new(u64::from(day.weekday().num_days_from_monday()));
    let matter_index: std::collections::HashMap<_, _> = projects
        .iter()
        .map(|project| (project.id, project))
        .collect();
    let mut totals = std::collections::HashMap::<_, i64>::new();
    for entry in store::time_entries::for_project_period(&pg, &ids, week, day)
        .await
        .map_err(server_error)?
    {
        let minutes = i64::from(entry.minutes);
        view.week_minutes += minutes;
        if entry.performed_on == day {
            view.today_minutes += minutes;
        }
    }
    for entry in store::time_entries::for_project_period(&pg, &ids, start, end)
        .await
        .map_err(server_error)?
    {
        let minutes = i64::from(entry.minutes);
        if (start..=end).contains(&entry.performed_on) {
            *totals.entry(entry.project_id).or_default() += minutes;
            if let Some(project) = matter_index
                .get(&entry.project_id)
                .filter(|_| view.recent.len() < 8)
            {
                view.recent.push(RecentEntry {
                    matter_code: project.code.clone(),
                    matter_name: project.name.clone(),
                    day: entry.performed_on,
                    description: entry.description,
                    minutes: entry.minutes,
                });
            }
        }
    }
    view.minutes = totals.values().sum();
    view.projects = projects
        .into_iter()
        .map(|p| Matter {
            minutes: totals.remove(&p.id).unwrap_or_default(),
            name: p.name,
            code: p.code,
        })
        .collect();
    Ok(view)
}

#[component]
pub fn BillingNavigation(matter: Option<String>) -> Element {
    rsx! {
        nav { class: "billing-dashboard-nav", aria_label: "Firm workspace",
            a { href: PATH, aria_current: matter.is_none().then_some("page"), "Billing dashboard" }
            if let Some(ref matter) = matter { span { aria_current: "page", "{matter} · Finances" } }
            a { href: "/app/projects", "Projects" }
            a { href: "/app/inbox", "Inbox" }
            a { href: "/app/team", "Team" }
        }
    }
}

#[component]
pub fn BillingDashboard() -> Element {
    let result = use_server_future(dashboard)?;
    let result = result.read();
    match &*result {
        Some(Ok(view)) => dashboard_body(view),
        Some(Err(_)) => {
            rsx! { main { h1 { "Billing dashboard" } p { role: "alert", "Billing is unavailable. Check the date range and try again." } a { href: PATH, "Return to billing" } } }
        }
        None => rsx! { main { p { "Loading billing…" } } },
    }
}

#[allow(clippy::too_many_lines)] // One dashboard has one period and action context.
fn dashboard_body(view: &Dashboard) -> Element {
    use crate::portal_project_detail::format_usd;
    let entry = crate::lawyer_dashboard::billing::PATH;
    rsx! {
        document::Title { "Billing dashboard" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        div { class: "billing-dashboard-shell nav-theme",
            crate::components::AppNavbar { main_id: "workspace-main", destinations: crate::app_chrome::app_destinations(view.role) }
            main { id: "workspace-main", tabindex: "-1", class: "billing-dashboard-main",
                h1 { "Billing dashboard" }
                if view.clerk {
                    p { "Open Projects to work on your assigned matters." }
                } else {
                    form { aria_label: "Billing period", class: "billing-dashboard-period", method: "get", action: PATH,
                        label { "From" input { class: "nav-input", name: "start", r#type: "date", value: "{view.start}", required: true } }
                        label { "Through" input { class: "nav-input", name: "end", r#type: "date", value: "{view.end}", required: true } }
                        button { class: "nav-btn nav-btn--secondary", "Apply dates" }
                    }
                    dl { class: "billing-dashboard-metrics",
                        div { dt { "Today" } dd { a { href: "{entry}?day={view.day}", "{view.today_minutes / 60}h {view.today_minutes % 60}m" } } }
                        div { dt { "This week" } dd { "{view.week_minutes / 60}h {view.week_minutes % 60}m" } }
                        div { dt { "Selected period" } dd { a { href: "#billing-dashboard-recent", "{view.minutes / 60}h {view.minutes % 60}m recorded" } } }
                        div { dt { "Unbilled time" } dd { "{format_usd(view.work_in_progress)}" } }
                        div { dt { "Outstanding invoices" } dd { "{format_usd(view.outstanding)}" } }
                    }
                    if let Some(code) = &view.timer {
                        a { class: "nav-link", href: "/app/projects/{code}/finances", "Open running timer" }
                    }
                    if let Some(error) = &view.error { p { role: "alert", "{error}" } }
                    if let Some(flash) = &view.flash { p { role: "status", "{flash}" } }
                    if !view.projects.is_empty() {
                        h2 { id: "record-time-heading", "Record time" }
                        document::Script { src: "/public/js/billing-proposals.js", defer: true }
                        div {id:"billing-entry-mode",hidden:true,
                            label {"Entry mode" select { class: "nav-select", id:"billing-mode",option {value:"1","Single"} option {value:"5","Multiple · 5 rows"} option {value:"10","Multiple · 10 rows"}}}
                        }
                        form { id: "billing-proposals", aria_labelledby: "record-time-heading", "data-timekeeper":view.timekeeper.map(|id|id.to_string()), method: "post", action: PATH,
                            input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                            fieldset { class: "billing-proposal-row",
                                legend { "Time entry" }
                                input { r#type: "hidden", name: "request_id", value: "{view.request_id}" }
                                label { "Matter"
                                    select { class: "nav-input", name: "project",
                                        option { value: "", "Choose a matter" }
                                        for matter in &view.projects {
                                            option { value: "{matter.code}", "{matter.name}" }
                                        }
                                    }
                                }
                                label { "Work date" input { class: "nav-input", name: "day", r#type: "date", value: "{view.day}" } }
                                label { "Activity" input { class: "nav-input", name: "activity", list: "billing-activities" } }
                                label { "Work performed" input { class: "nav-input", name: "description", maxlength: 2000 } }
                                label { "Duration" input { class: "nav-input", name: "hours", maxlength: 32, aria_describedby: "billing-duration-help" } }
                            }
                            p { id: "billing-duration-help", "Enter hours (1.2), hours and minutes (1:15 or 1h 15m), or minutes (75m). Each entry rounds up to six minutes." }
                            datalist { id: "billing-activities", option { value: "Analysis" } }
                            button { class: "nav-btn nav-btn--secondary", r#type: "button", id: "billing-add-row", hidden: true, "Add row" }
                            output { id: "billing-total", aria_label: "Total time", "0.0 hours" }
                            button { class: "nav-btn nav-btn--primary", "Save for review" }
                        }
                    }
                    h2 { id: "pending-time-heading", "Time awaiting review" }
                    if view.pending.is_empty() { p { "No time awaits your review." } }
                    else {
                        form { aria_labelledby: "pending-time-heading", method:"post", action:PATH,
                            input {r#type: "hidden",name:"_csrf",value:"{view.csrf}"}
                            input {r#type: "hidden",name:"action",value:"approve"}
                            for row in &view.pending {
                                if row.source == "jujutsu" {
                                    p { "{row.matter} · {row.day} · {row.minutes} minutes · Jujutsu "
                                        a {href:"/app/projects/{row.code}/finances","Review change"}
                                    }
                                } else {
                                    label {class: "workspace-approval",
                                        input { class: "nav-checkbox", r#type: "checkbox",name:"selection",value:"{row.project}/{row.id}"}
                                        "{row.matter} · {row.day} · {row.minutes} minutes · {row.narrative}"
                                    }
                                }
                            }
                            if view.pending.iter().any(|r| r.source != "jujutsu") {
                                label { "Disposition" select { class: "nav-select", name:"decision",option {value:"bill","Billable"} option {value:"no_charge","No charge"}} }
                                button {class: "nav-btn nav-btn--primary","Approve selected"}
                            }
                        }
                    }
                    a { class: "nav-link", href: "{entry}?day={view.day}", "Review daily entries" }
                    section { id: "billing-dashboard-recent",
                        h2 { "Recent entries in this period" }
                        if view.recent.is_empty() { p { "No time is recorded in this period." } }
                        for item in &view.recent {
                            p {
                                a { class: "nav-link", href: "/app/projects/{item.matter_code}/finances", "{item.matter_name}" }
                                " · {item.day} · {item.minutes} minutes · {item.description}"
                            }
                        }
                    }
                    h2 { "Matters" }
                    if view.projects.is_empty() { p { "You have no matters available for billing." } }
                    ul { class: "billing-dashboard-matters",
                        for matter in &view.projects {
                            li {
                                a { class: "nav-link", href: "/app/projects/{matter.code}/finances", "{matter.name}" }
                                span { "{matter.minutes / 60}h {matter.minutes % 60}m" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn billing_dashboard_hides_billing_controls_for_clerks_and_links_matter_finances() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let mut view = Dashboard {
            clerk: false,
            role: crate::people::ViewerRole::Lawyer,
            pending: Vec::new(),
            request_id: uuid::Uuid::nil(),
            timekeeper: None,
            start: day,
            end: day,
            day,
            minutes: 18,
            today_minutes: 18,
            week_minutes: 18,
            recent: Vec::new(),
            work_in_progress: 0,
            outstanding: 0,
            csrf: String::new(),
            timer: None,
            flash: None,
            error: None,
            projects: vec![Matter {
                name: "Example matter".into(),
                code: "example".into(),
                minutes: 18,
            }],
        };
        let lawyer = dioxus_ssr::render_element(dashboard_body(&view));
        assert!(lawyer.contains("/app/projects/example/finances"));
        assert!(lawyer.contains("0h 18m recorded"));
        assert!(lawyer.contains("Save for review"));
        view.clerk = true;
        let clerk = dioxus_ssr::render_element(dashboard_body(&view));
        assert!(clerk.contains("assigned matters"));
        assert!(!clerk.contains("/app/projects/example/finances"));
        assert!(!clerk.contains("Save for review"));
    }

    fn render_body(view: &Dashboard) -> String {
        dioxus_ssr::render_element(dashboard_body(view))
    }

    #[test]
    fn billing_dashboard_shows_the_timer_flash_recent_rows_and_an_empty_matter_list() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
        let view = Dashboard {
            clerk: false,
            role: crate::people::ViewerRole::Lawyer,
            pending: Vec::new(),
            request_id: uuid::Uuid::nil(),
            timekeeper: None,
            start: day,
            end: day,
            day,
            minutes: 125,
            today_minutes: 61,
            week_minutes: 120,
            recent: vec![RecentEntry {
                matter_code: "example".into(),
                matter_name: "Example matter".into(),
                day,
                description: "Draft the motion".into(),
                minutes: 61,
            }],
            work_in_progress: 2500,
            outstanding: 0,
            csrf: "synthetic-csrf".into(),
            timer: Some("example".into()),
            flash: Some("Entry added.".into()),
            error: Some("Choose a date range of up to one year.".into()),
            projects: vec![Matter {
                name: "Example matter".into(),
                code: "example".into(),
                minutes: 125,
            }],
        };
        let html = render_body(&view);
        assert!(html.contains("Open running timer"));
        assert!(html.contains("/app/projects/example/finances"));
        assert!(html.contains("Entry added."));
        assert!(html.contains("Choose a date range of up to one year."));
        assert!(html.contains("Draft the motion"));
        assert!(html.contains("1h 1m"));
        assert!(html.contains("2h 5m recorded"));
        assert!(html.contains("2h 0m"));
        assert!(html.contains("synthetic-csrf"));
        assert!(html.contains("Example matter"));

        let empty = Dashboard {
            projects: Vec::new(),
            recent: Vec::new(),
            timer: None,
            flash: None,
            error: None,
            minutes: 0,
            today_minutes: 0,
            week_minutes: 0,
            ..view
        };
        let html = render_body(&empty);
        assert!(html.contains("No time is recorded in this period."));
        assert!(html.contains("You have no matters available for billing."));
        assert!(!html.contains("Add entry"));
        assert!(!html.contains("Open running timer"));
    }

    #[test]
    fn billing_navigation_marks_the_dashboard_or_the_open_matter() {
        let dashboard = dioxus_ssr::render_element(rsx! { BillingNavigation { matter: None } });
        assert!(dashboard.contains("aria-current=\"page\""));
        assert!(dashboard.contains("Billing dashboard"));
        assert!(dashboard.contains("href=\"/app/projects\""));
        let matter = dioxus_ssr::render_element(rsx! {
            BillingNavigation { matter: Some("Example matter".into()) }
        });
        assert!(matter.contains("Example matter · Finances"));
        assert!(matter.contains("href=\"/app/inbox\""));
        assert!(matter.contains("href=\"/app/team\""));
    }
}
