//! Time entries: the lawyer's time, and the firm's, in the billing prototype's layout (`timeView` in
//! `guieb-shook/billing/v1/app.js`). Filters are plain GET values, entries are grouped by day with each day's hours
//! and value, and new time is entered in the shared Single and Multiple drawers. A link that names one `day` (or one
//! `attorney`), as the old daily billing page did, still opens that day (or that attorney's time).
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::billing_entry::{day_label, dollars, dollars_cents, hours, EntryForm, EntryMatter};
use crate::people::ViewerRole;

pub const PATH: &str = "/app/lawyer/billing";

const LOCK: &str = r#"<svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2"><rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/></svg>"#;

/// The query values the toolbar submits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filters {
    /// `me`, `all`, or one attorney's id.
    #[serde(default)]
    who: Option<String>,
    /// `cur`, `prev`, `week`, `last7` or `year`.
    #[serde(default)]
    period: Option<String>,
    /// One day, as the old daily page linked to it.
    #[serde(default)]
    day: Option<chrono::NaiveDate>,
    /// One attorney, as the old daily page linked to it.
    #[serde(default)]
    attorney: Option<Uuid>,
    #[serde(default)]
    matter: Option<String>,
    /// `all`, `unbilled` or `billed`.
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    history: bool,
    #[serde(default)]
    flash: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// One time entry as a row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Row {
    id: Uuid,
    /// Unbilled, and the viewer's own entry or the viewer is an Owner: the row opens the Edit drawer.
    editable: bool,
    day: chrono::NaiveDate,
    attorney: String,
    matter_code: String,
    matter_name: String,
    description: String,
    activity: Option<String>,
    minutes: i32,
    billable: bool,
    rate_cents: i32,
    cents: i64,
    /// `unbilled`, `reserved`, `invoiced` or `written_off`.
    status: String,
    inserted_at: chrono::DateTime<chrono::Utc>,
}

impl Row {
    fn locked(&self) -> bool {
        self.status != "unbilled"
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct CommitContext {
    href: String,
    day: chrono::NaiveDate,
    subject: String,
    author: String,
    short_sha: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct CommitHistory {
    repository: Option<String>,
    commits: Vec<CommitContext>,
    message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimeEntriesView {
    role: ViewerRole,
    today: chrono::NaiveDate,
    person: Option<crate::redesign::ShellPerson>,
    filters: Filters,
    who: String,
    period: String,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
    attorneys: Vec<(Uuid, String)>,
    matters: Vec<EntryMatter>,
    rows: Vec<Row>,
    review: Option<(chrono::NaiveDate, i64)>,
    history: Option<CommitHistory>,
    timer: Option<String>,
    csrf: String,
    row_ids: Vec<Uuid>,
}

/// The month around `day` (the billing period), and the one before it.
fn month(day: chrono::NaiveDate) -> (chrono::NaiveDate, chrono::NaiveDate) {
    use chrono::Datelike;
    let start = day.with_day(1).unwrap_or(day);
    let end = start
        .checked_add_months(chrono::Months::new(1))
        .and_then(|d| d.pred_opt())
        .unwrap_or(day);
    (start, end)
}

fn range(period: &str, today: chrono::NaiveDate) -> (chrono::NaiveDate, chrono::NaiveDate) {
    use chrono::Datelike;
    let days = |n: u64| chrono::Days::new(n);
    match period {
        "prev" => month(month(today).0 - days(1)),
        "week" => {
            let monday = today - days(u64::from(today.weekday().num_days_from_monday()));
            (monday, monday + days(6))
        }
        "last7" => (today - days(6), today),
        "year" => (today - days(365), today),
        _ => month(today),
    }
}

#[server]
#[allow(
    clippy::too_many_lines,
    reason = "One read scopes, filters and prices the period's entries."
)]
pub async fn get_time_entries() -> Result<TimeEntriesView, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    let role = crate::admin_listing::require_lawyer().await?;
    let actor = crate::admin_listing::injected_person_id()
        .await
        .ok_or_else(|| ServerFnError::new("A signed-in attorney is required."))?;
    let axum::extract::Query(filters) =
        FullstackContext::extract::<axum::extract::Query<Filters>, _>().await?;
    let today = chrono::Utc::now().date_naive();
    let db = consume_context::<store::application_store::ApplicationStore>();
    let brand = crate::app_chrome::request_brand().await;
    let mut projects = store::access::time_review_projects_for_brand(
        &db,
        actor,
        super::store_role(role),
        brand.as_str(),
    )
    .await
    .map_err(server_error)?;
    projects.sort_by(|a, b| (&a.name, &a.code).cmp(&(&b.name, &b.code)));
    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(server_error)?;
    let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
    let review_day = filters.day.unwrap_or_else(|| {
        chrono::Utc::now()
            .with_timezone(&store::time_review::TIME_ZONE)
            .date_naive()
    });
    let review = store::time_review::for_attorney(&pg, review_day, actor, &ids)
        .await
        .map_err(server_error)?
        .map(|minutes| (review_day, minutes));
    let admin_firms = store::firms::admin_firm_ids(&db, actor)
        .await
        .map_err(server_error)?;
    let attorneys = store::time_entries::project_timekeepers(&pg, &ids, actor)
        .await
        .map_err(server_error)?;
    let who = filters
        .attorney
        .map(|id| id.to_string())
        .or_else(|| filters.who.clone())
        .filter(|w| w == "all" || w == "me" || attorneys.iter().any(|(id, _)| id.to_string() == *w))
        .unwrap_or_else(|| "me".into());
    let period = filters.period.clone().unwrap_or_else(|| "cur".into());
    let (start, end) = match filters.day {
        Some(day) => (day, day),
        None => range(&period, today),
    };
    let mut history = None;
    if filters.history {
        if let Some(project) = projects
            .iter()
            .find(|p| filters.matter.as_ref() == Some(&p.code))
        {
            if store::access::matter_viewer(&db, Some(actor), super::store_role(role), project.id)
                .await
                .map_err(server_error)?
                .is_some_and(store::access::MatterViewer::is_firm_side)
            {
                history = Some(project_commit_history(&db, project, start, end).await);
            }
        }
    }
    let entries = store::time_entries::for_project_period(&pg, &ids, start, end)
        .await
        .map_err(server_error)?;
    let names: std::collections::HashMap<_, _> = attorneys.iter().cloned().collect();
    let by_id: std::collections::HashMap<_, _> = projects.iter().map(|p| (p.id, p)).collect();
    let q = filters.q.as_deref().unwrap_or("").trim().to_lowercase();
    let status = filters.status.as_deref().unwrap_or("all");
    let mut rows: Vec<Row> = entries
        .into_iter()
        .filter(|e| (start..=end).contains(&e.performed_on))
        .filter(|e| match who.as_str() {
            "all" => true,
            "me" => e.attorney_id == actor,
            id => e.attorney_id.to_string() == id,
        })
        .filter_map(|e| {
            let project = by_id.get(&e.project_id)?;
            let status_key = match &e.billing_status {
                store::time_entries::BillingStatus::Unbilled => "unbilled",
                store::time_entries::BillingStatus::Reserved => "reserved",
                store::time_entries::BillingStatus::Invoiced { .. } => "invoiced",
                store::time_entries::BillingStatus::WrittenOff { .. } => "written_off",
            };
            let counted = e.billable && status_key != "written_off";
            Some(Row {
                id: e.id,
                editable: status_key == "unbilled"
                    && (e.attorney_id == actor
                        || role == ViewerRole::Owner
                        || project
                            .firm_id
                            .is_some_and(|firm| admin_firms.contains(&firm))),
                day: e.performed_on,
                attorney: names
                    .get(&e.attorney_id)
                    .cloned()
                    .unwrap_or_else(|| "Attorney".into()),
                matter_code: project.code.clone(),
                matter_name: project.name.clone(),
                cents: if counted {
                    store::time_entries::entry_amount_cents(e.minutes, e.rate_cents_per_hour)
                } else {
                    0
                },
                description: e.description,
                activity: e.activity,
                minutes: e.minutes,
                billable: e.billable,
                rate_cents: e.rate_cents_per_hour,
                status: status_key.into(),
                inserted_at: e.inserted_at,
            })
        })
        .filter(|r| {
            filters
                .matter
                .as_deref()
                .is_none_or(|m| m.is_empty() || r.matter_code == m)
        })
        .filter(|r| match status {
            "unbilled" => !r.locked(),
            "billed" => r.locked(),
            _ => true,
        })
        .filter(|r| {
            q.is_empty()
                || format!(
                    "{} {} {} {}",
                    r.description,
                    r.activity.as_deref().unwrap_or(""),
                    r.matter_code,
                    r.matter_name
                )
                .to_lowercase()
                .contains(&q)
        })
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse((r.day, r.inserted_at)));
    let rates = store::attorney_rates::resolve_hourly_rates_cents(&pg, actor, &ids, today)
        .await
        .map_err(server_error)?;
    let principal_of = crate::billing_entry::principal_firms(Some(actor)).await;
    let timer = store::timers::running_for_person(&pg, actor)
        .await
        .map_err(server_error)?
        .and_then(|t| by_id.get(&t.project_id).map(|p| p.code.clone()));
    let person = store::persons::find_by_id(&db, actor)
        .await
        .map_err(server_error)?
        .map(|p| crate::redesign::ShellPerson::of(p, role));
    let axum::Extension(csrf) =
        FullstackContext::extract::<axum::Extension<crate::csrf::CsrfToken>, _>().await?;
    let choices: std::collections::HashSet<_> =
        store::access::active_participating_projects(&db, Some(actor), super::store_role(role))
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|project| project.id)
            .collect();
    Ok(TimeEntriesView {
        role,
        today,
        person,
        filters,
        who,
        period,
        start,
        end,
        attorneys,
        matters: projects
            .iter()
            .filter(|p| choices.contains(&p.id))
            .map(|p| EntryMatter {
                code: p.code.clone(),
                name: p.name.clone(),
                rate_cents: rates.get(&p.id).copied(),
                priceable: p.firm_id.is_some_and(|firm| principal_of.contains(&firm)),
            })
            .collect(),
        rows,
        review,
        history,
        timer,
        csrf: csrf.0,
        row_ids: (0..11).map(|_| Uuid::now_v7()).collect(),
    })
}

#[cfg(feature = "server")]
async fn project_commit_history(
    db: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> CommitHistory {
    const PAGE_SIZE: u16 = 50;
    let mut history = CommitHistory {
        repository: None,
        commits: Vec::new(),
        message: None,
    };
    let kms = cloud::runtime_kms_from_env().await;
    let forge = store::project_surfaces::forgejo_for_project(db, project.id, kms.as_ref(), |key| {
        std::env::var(key).ok()
    })
    .await;
    let (Ok(forge), Some(repository)) = (forge, project.repository_url.as_deref()) else {
        history.message = Some("Forgejo history is unavailable for this matter.".into());
        return history;
    };
    if !forge.verify_repository_url(&project.code, repository) {
        history.message = Some("Forgejo history is unavailable for this matter.".into());
        return history;
    }
    let repository = repository.trim_end_matches('/');
    let repository = repository.strip_suffix(".git").unwrap_or(repository);
    history.repository = Some(format!("{repository}/commits/branch/main"));
    // Bound the interactive lookup. The Forgejo link remains available for longer histories.
    for page in 1..=4 {
        let Ok(commits) = forge
            .commit_history_page(&project.code, page, PAGE_SIZE)
            .await
        else {
            history.message =
                Some("Forgejo history could not be loaded. Open Forgejo to check the log.".into());
            return history;
        };
        let count = commits.len();
        history
            .commits
            .extend(commits.into_iter().filter_map(|commit| {
                let day = commit.date().date_naive();
                let sha = &commit.sha;
                if !(start..=end).contains(&day)
                    || !matches!(sha.len(), 40 | 64)
                    || !sha.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return None;
                }
                Some(CommitContext {
                    href: format!("{repository}/commit/{sha}"),
                    day,
                    subject: commit.subject().chars().take(2000).collect(),
                    author: commit.author().to_owned(),
                    short_sha: sha[..7].to_owned(),
                })
            }));
        if count < usize::from(PAGE_SIZE) {
            return history;
        }
    }
    history.message = Some(
        "Showing matches from the latest 200 commits. Open Forgejo to look further back.".into(),
    );
    history
}

#[component]
pub fn DailyBilling() -> Element {
    let result = use_server_future(get_time_entries)?;
    let view = result.read();
    match &*view {
        Some(Ok(view)) => time_body(view),
        Some(Err(_)) => {
            rsx! { main { h1 { "Time entries" } p { role: "alert", "Billing is unavailable." } } }
        }
        None => rsx! { main { p { "Loading billing…" } } },
    }
}

fn pill(row: &Row) -> Element {
    let (class, label, lock) = match row.status.as_str() {
        "written_off" => ("pill nonbill", "Written off", true),
        "invoiced" => ("pill billed", "Billed", true),
        "reserved" => ("pill billed", "Billing", true),
        _ if !row.billable => ("pill nonbill", "No charge", false),
        _ => ("pill unbilled", "Unbilled", false),
    };
    rsx! {
        span { class,
            if lock { span { dangerous_inner_html: LOCK } " " }
            "{label}"
        }
    }
}

fn entry_row(row: &Row) -> Element {
    let initials = crate::redesign::initials(&row.attorney);
    rsx! {
        a { class: "erow", href: "/app/projects/{row.matter_code}/billing",
            title: if row.editable { "Edit this entry" } else { "" },
            "data-edit-id": if row.editable { row.id.to_string() } else { String::new() },
            "data-facts": (!row.editable).then(|| crate::item_drawer::facts("Time entry", &row.description, &[
                ("Date", &row.day.format("%B %-d, %Y").to_string()),
                ("Hours", &hours(i64::from(row.minutes))),
                ("Amount", &if row.billable { dollars_cents(row.cents) } else { "No charge".into() }),
                ("Activity", row.activity.as_deref().unwrap_or_default()),
                ("Attorney", &row.attorney),
                ("Matter", &row.matter_name),
            ], "Open matter billing")),
            "data-edit-day": "{row.day}",
            "data-edit-hours": "{hours(i64::from(row.minutes))}",
            "data-edit-desc": "{row.description}",
            "data-edit-act": "{row.activity.clone().unwrap_or_default()}",
            "data-edit-billable": "{row.billable}",
            "data-edit-matter": "{row.matter_name}",
            "data-csv": "{row.day}\t{row.attorney}\t{row.matter_code}\t{row.activity.clone().unwrap_or_default()}\t{row.description}\t{hours(i64::from(row.minutes))}\t{row.rate_cents}\t{row.cents}\t{row.status}",
            span { class: "avatar", title: "{row.attorney}", "{initials}" }
            div { class: "what",
                div { class: "m", "{row.matter_name}" code { "{row.matter_code}" } }
                div { class: "d", "{row.description}" }
            }
            div { class: "act", "{row.activity.clone().unwrap_or_default()}" }
            div { class: "h num", "{hours(i64::from(row.minutes))}" }
            div { class: "amt num", if row.billable { "{dollars_cents(row.cents)}" } else { "—" } }
            div { class: "st", {pill(row)} }
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "The page mirrors the prototype's toolbar, summary and grouped rows."
)]
fn time_body(view: &TimeEntriesView) -> Element {
    let f = &view.filters;
    let rows = &view.rows;
    let total: i64 = rows.iter().map(|r| i64::from(r.minutes)).sum();
    let billable: i64 = rows
        .iter()
        .filter(|r| r.billable)
        .map(|r| i64::from(r.minutes))
        .sum();
    let value: i64 = rows.iter().map(|r| r.cents).sum();
    let unbilled: i64 = rows.iter().filter(|r| !r.locked()).map(|r| r.cents).sum();
    let mut days: Vec<(chrono::NaiveDate, Vec<&Row>)> = Vec::new();
    for row in rows {
        match days.last_mut() {
            Some((day, list)) if *day == row.day => list.push(row),
            _ => days.push((row.day, vec![row])),
        }
    }
    let (cur_start, cur_end) = range("cur", view.today);
    let (prev_start, prev_end) = range("prev", view.today);
    let short = |d: chrono::NaiveDate| d.format("%b %-d").to_string();
    let periods = [
        (
            "cur",
            format!("This period ({} – {})", short(cur_start), short(cur_end)),
        ),
        (
            "prev",
            format!("Last period ({} – {})", short(prev_start), short(prev_end)),
        ),
        ("week", "This week".to_owned()),
        ("last7", "Last 7 days".to_owned()),
        ("year", "Last 12 months".to_owned()),
    ];
    let matter = f.matter.clone().unwrap_or_default();
    let status = f.status.clone().unwrap_or_else(|| "all".into());
    let q = f.q.clone().unwrap_or_default();
    let named = view
        .attorneys
        .iter()
        .find(|(id, _)| id.to_string() == view.who)
        .map(|(_, n)| n.clone());
    let form = EntryForm {
        csrf: view.csrf.clone(),
        name: view
            .person
            .as_ref()
            .map_or_else(|| "You".into(), |p| p.name.clone()),
        day: f
            .day
            .or(view.review.map(|(day, _)| day))
            .unwrap_or(view.today),
        row_ids: view.row_ids.clone(),
        matters: view.matters.clone(),
        return_to: PATH.into(),
    };
    let can_add = !view.matters.is_empty();
    let review = view.review.map(|(day, minutes)| (short(day), minutes));
    let hidden = |except: &str| -> Vec<(&'static str, String)> {
        let mut out = vec![
            ("who", view.who.clone()),
            ("matter", matter.clone()),
            ("status", status.clone()),
            ("q", q.clone()),
        ];
        match f.day {
            Some(day) => out.push(("day", day.to_string())),
            None => out.push(("period", view.period.clone())),
        }
        if f.history && except != "matter" {
            out.push(("history", "true".into()));
        }
        out.retain(|(k, v)| *k != except && !v.is_empty());
        out
    };
    rsx! {
        document::Title { "Time entries · Navigator" }
        document::Stylesheet { href: crate::billing_entry::STYLESHEET_HREF }
        document::Script { src: crate::billing_entry::SCRIPT_SRC, defer: true }
        crate::redesign::Shell {
            destinations: crate::app_chrome::app_destinations(view.role),
            active: "Billing",
            person: view.person.clone(),
            firms: crate::redesign::ShellFirms { path: PATH.into(), ..Default::default() },
            alerts: 0,
            subnav: crate::billing_entry::subnav("Time entries"),
            div { class: "billing-embed", div { class: "billing-app", "data-today": "{view.today}", div { class: "main",
                {crate::billing_entry::billing_bar("Time entries", can_add)}
                div { class: "content",
                    div { class: "page-head",
                        div {
                            h1 { "Time entries" }
                            p { "Entries can be edited or deleted until their invoice goes out." }
                        }
                        div { class: "actions",
                            button { class: "btn", r#type: "button", "data-export-csv": "true", "Export CSV" }
                            if can_add { button { class: "btn primary hide-sm", r#type: "button", "data-new-entry": "true", "+ New time entry" } }
                        }
                    }
                    if let Some((label, minutes)) = &review {
                        section { class: "card", style: "margin-bottom:14px", "aria-label": "Daily time review",
                            div { class: "card-body",
                                strong { "Daily time review · {label}" }
                                p { "{minutes} minutes recorded by 5 p.m. Eastern." }
                                if can_add {
                                    button { class: "nav-btn nav-btn--primary", r#type: "button", "data-new-entry": "true", "Add more time" }
                                }
                            }
                        }
                    }
                    if let Some(error) = &f.error { div { class: "card", role: "alert", style: "margin-bottom:14px", div { class: "card-body", style: "color:var(--red)", "{error}" } } }
                    if let Some(flash) = &f.flash { div { class: "card", role: "status", style: "margin-bottom:14px", div { class: "card-body", "{flash}" } } }
                    div { class: "card",
                        div { class: "toolbar",
                            form { class: "seg", method: "get", action: PATH,
                                for (k, v) in hidden("who") { input { r#type: "hidden", name: k, value: "{v}" } }
                                button { name: "who", value: "me", class: if view.who == "me" { "on" } else { "" }, "Mine" }
                                button { name: "who", value: "all", class: if view.who == "all" { "on" } else { "" }, "Everyone" }
                                if let Some(name) = &named { button { name: "who", value: "{view.who}", class: "on", "{name}" } }
                            }
                            form { method: "get", action: PATH, "data-autosubmit": "true", style: "display:contents",
                                for (k, v) in hidden("period").into_iter().filter(|(k, _)| *k != "day") { input { r#type: "hidden", name: k, value: "{v}" } }
                                select { class: "field", name: "period", "aria-label": "Period",
                                    if let Some(day) = f.day { option { value: "", selected: true, {day.format("%a, %b %-d, %Y").to_string()} } }
                                    for (v, label) in periods { option { value: v, selected: f.day.is_none() && view.period == v, "{label}" } }
                                }
                                noscript { button { class: "nav-btn nav-btn--secondary", "Apply" } }
                            }
                            form { method: "get", action: PATH, "data-autosubmit": "true", style: "display:contents",
                                for (k, v) in hidden("matter") { input { r#type: "hidden", name: k, value: "{v}" } }
                                select { class: "field", name: "matter", "aria-label": "Matter",
                                    option { value: "", "All matters" }
                                    for m in &view.matters { option { value: "{m.code}", selected: matter == m.code, "{m.name}" } }
                                }
                                noscript { button { class: "nav-btn nav-btn--secondary", "Apply" } }
                            }
                            form { method: "get", action: PATH, "data-autosubmit": "true", style: "display:contents",
                                for (k, v) in hidden("status") { input { r#type: "hidden", name: k, value: "{v}" } }
                                select { class: "field", name: "status", "aria-label": "Status",
                                    option { value: "all", selected: status == "all", "Any status" }
                                    option { value: "unbilled", selected: status == "unbilled", "Unbilled (editable)" }
                                    option { value: "billed", selected: status == "billed", "Billed (locked)" }
                                }
                                noscript { button { class: "nav-btn nav-btn--secondary", "Apply" } }
                            }
                            form { class: "search", method: "get", action: PATH, role: "search",
                                for (k, v) in hidden("q") { input { r#type: "hidden", name: k, value: "{v}" } }
                                span { dangerous_inner_html: r#"<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>"# }
                                input { class: "field", name: "q", placeholder: "Search descriptions", value: "{q}", "aria-label": "Search descriptions" }
                            }
                        }
                        div { class: "summary-bar",
                            div { b { class: "num", "{rows.len()}" } "Entries" }
                            div { b { class: "num", "{hours(total)}" } "Hours" }
                            div { b { class: "num", "{hours(billable)}" } "Billable hours" }
                            div { b { class: "num", "{dollars(value)}" } "Value" }
                            div { b { class: "num", "{dollars(unbilled)}" } "Unbilled" }
                        }
                        div { class: "entries", id: "time-rows",
                            div { class: "erow head", div {} div { "Matter · description" } div { class: "act", "Activity" } div { class: "h", "Hours" } div { class: "amt", "Amount" } div { class: "st", "Status" } }
                            if days.is_empty() { div { class: "empty", b { "No entries match" } "Try a different period or filter." } }
                            for (day, list) in &days {
                                div { class: "day-head",
                                    b { "data-day": "{day}", "{day_label(view.today, *day)}" }
                                    span { class: "muted", "data-day-short": "{day}", if *day == view.today || Some(*day) == view.today.pred_opt() { {day.format("%b %-d").to_string()} } }
                                    span { class: "tot",
                                        b { class: "num", {format!("{} h", hours(list.iter().map(|r| i64::from(r.minutes)).sum()))} }
                                        {format!(" · {}", dollars_cents(list.iter().map(|r| r.cents).sum()))}
                                    }
                                }
                                for row in list { {entry_row(row)} }
                            }
                        }
                    }
                    if !matter.is_empty() {
                        div { class: "card", style: "margin-top:14px",
                            div { class: "card-body",
                                if let Some(history) = &view.history {
                                    h2 { "Git history" }
                                    p { "{view.start} to {view.end}" }
                                    if let Some(repository) = &history.repository {
                                        a { href: "{repository}", target: "_blank", rel: "noopener noreferrer", "Open Forgejo commit log" }
                                    }
                                    if let Some(message) = &history.message { p { "{message}" } }
                                    else if history.commits.is_empty() { p { "No commits in this period." } }
                                    if !history.commits.is_empty() {
                                        ul {
                                            for commit in &history.commits {
                                                li { key: "{commit.href}",
                                                    "{commit.day} · {commit.author} · "
                                                    a { href: "{commit.href}", target: "_blank", rel: "noopener noreferrer", "{commit.short_sha} {commit.subject}" }
                                                    " "
                                                    if commit.day <= view.today && !commit.subject.is_empty() {
                                                        button { class: "nav-btn nav-btn--secondary", r#type: "button",
                                                            "data-commit-matter": "{matter}",
                                                            "data-commit-day": "{commit.day}",
                                                            "data-commit-subject": "{commit.subject}",
                                                            "Use in time entry"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else if !f.history {
                                    form { method: "get", action: PATH,
                                        for (k, v) in hidden("history") { input { r#type: "hidden", name: k, value: "{v}" } }
                                        button { class: "nav-btn nav-btn--secondary", name: "history", value: "true", "View Git history for this period" }
                                    }
                                }
                            }
                        }
                    }
                    if can_add { {crate::billing_entry::drawers(&form)} }
                    {crate::billing_entry::edit_drawer(&view.csrf, PATH)}
                }
            } } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(day: u32, minutes: i32, cents: i64, status: &str, billable: bool) -> Row {
        Row {
            id: Uuid::nil(),
            editable: status == "unbilled",
            day: chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap(),
            attorney: "Waleed Amer".into(),
            matter_code: "sample".into(),
            matter_name: "Sample matter".into(),
            description: "Reviewed the file".into(),
            activity: Some("Review".into()),
            minutes,
            billable,
            rate_cents: 32_500,
            cents,
            status: status.into(),
            inserted_at: chrono::Utc::now(),
        }
    }

    fn view(rows: Vec<Row>) -> TimeEntriesView {
        TimeEntriesView {
            role: ViewerRole::Lawyer,
            today: chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
            person: None,
            filters: Filters::default(),
            who: "me".into(),
            period: "cur".into(),
            start: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            end: chrono::NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            attorneys: Vec::new(),
            matters: vec![EntryMatter {
                code: "sample".into(),
                name: "Sample matter".into(),
                rate_cents: Some(32_500),
                priceable: false,
            }],
            rows,
            review: None,
            history: None,
            timer: None,
            csrf: "t".into(),
            row_ids: vec![Uuid::nil(); 11],
        }
    }

    #[test]
    fn daily_time_review_shows_the_recorded_minutes_and_add_action() {
        let mut view = view(Vec::new());
        view.review = Some((view.today, 54));
        let html = dioxus_ssr::render_element(time_body(&view));
        assert!(html.contains("54 minutes recorded by 5 p.m. Eastern."));
        assert!(html.contains("Add more time"));
    }

    #[test]
    fn manual_time_entry_opens_with_commit_context() {
        let mut view = view(Vec::new());
        view.filters.matter = Some("sample".into());
        view.filters.history = true;
        view.history = Some(CommitHistory {
            repository: Some(
                "https://forge.example.test/sample-firm/sample/commits/branch/main".into(),
            ),
            message: None,
            commits: vec![CommitContext {
                href: "https://forge.example.test/sample-firm/sample/commit/0123456".into(),
                day: view.today,
                subject: "Update the draft <for review>".into(),
                author: "Sample Lawyer".into(),
                short_sha: "0123456".into(),
            }],
        });
        let html = dioxus_ssr::render_element(time_body(&view));
        assert!(html.contains("Open Forgejo commit log"));
        assert!(html.contains("Use in time entry"));
        assert!(html.contains(r#"data-commit-matter="sample""#));
        assert!(html.contains(r#"data-commit-day="2026-12-02""#));
        assert!(html.contains("Update the draft &#60;for review&#62;"));
        assert!(!html.contains("<for review>"));
    }

    #[test]
    fn rows_group_by_day_with_totals_and_status_pills() {
        let html = dioxus_ssr::render_element(time_body(&view(vec![
            row(2, 72, 39_000, "unbilled", true),
            row(2, 30, 0, "unbilled", false),
            row(1, 60, 32_500, "invoiced", true),
        ])));
        assert!(html.contains("Today") && html.contains("Yesterday"));
        assert!(html.contains("1.7 h"), "today's hours: {html}");
        assert!(html.contains("$390.00") && html.contains("No charge") && html.contains("Billed"));
        // Summary: 3 entries, 2.7 hours, 2.2 billable, $715 value, $390 unbilled.
        for text in ["<b class=\"num\">3</b>", "2.7", "2.2", "$715", "$390"] {
            assert!(html.contains(text), "{text}");
        }
        assert!(html.contains("Review") && html.contains("Export CSV"));
    }

    #[test]
    fn an_unbilled_entry_opens_the_edit_drawer_and_an_invoiced_one_does_not() {
        let html = dioxus_ssr::render_element(time_body(&view(vec![
            row(2, 72, 39_000, "unbilled", true),
            row(1, 60, 32_500, "invoiced", true),
        ])));
        assert!(html.contains("Edit time entry") && html.contains("id=\"edit-form\""));
        assert_eq!(
            html.matches(&format!("data-edit-id=\"{}\"", Uuid::nil()))
                .count(),
            1,
            "only the unbilled row is editable"
        );
        assert!(html.contains("data-edit-hours=\"1.2\""));
    }

    #[test]
    fn periods_follow_the_billing_month() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let d = |m, d| chrono::NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        assert_eq!(range("cur", today), (d(12, 1), d(12, 31)));
        assert_eq!(range("prev", today), (d(11, 1), d(11, 30)));
        assert_eq!(range("week", today), (d(11, 30), d(12, 6)));
        assert_eq!(range("last7", today), (d(11, 26), d(12, 2)));
    }

    #[test]
    fn an_empty_period_says_so() {
        let html = dioxus_ssr::render_element(time_body(&view(Vec::new())));
        assert!(html.contains("No entries match"));
    }
}
