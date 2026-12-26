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
    /// The signed-in person, for the redesign's shell and greeting.
    #[serde(default)]
    person: Option<crate::redesign::ShellPerson>,
    /// Fresh request ids for the entry forms' rows (each row saves once).
    #[serde(default)]
    row_ids: Vec<uuid::Uuid>,
    /// This week, Monday first: the day, and the person's billable and non-billable minutes.
    #[serde(default)]
    week: Vec<(chrono::NaiveDate, i64, i64)>,
    /// The person's entries today.
    #[serde(default)]
    today_count: usize,
    /// The person's billable minutes and amount in the selected period.
    #[serde(default)]
    period_billable_minutes: i64,
    #[serde(default)]
    period_billable_cents: i64,
    /// The person's work not yet on an invoice: minutes and amount.
    #[serde(default)]
    unbilled_minutes: i64,
    #[serde(default)]
    unbilled_cents: i64,
    /// How many of these matters bill on a cycle of their own rather than the default.
    #[serde(default)]
    own_cycles: usize,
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
    active: bool,
    /// The signed-in person's hourly rate on this matter today, for the entry forms' amount.
    #[serde(default)]
    rate: Option<i32>,
    /// A principal of the matter's firm may type a rate for one entry.
    #[serde(default)]
    priceable: bool,
}

#[derive(Clone, Deserialize, Serialize)]
struct RecentEntry {
    matter_code: String,
    matter_name: String,
    day: chrono::NaiveDate,
    description: String,
    minutes: i32,
    #[serde(default)]
    locked: bool,
    id: uuid::Uuid,
    activity: Option<String>,
    billable: bool,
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
        person: None,
        row_ids: (0..12).map(|_| uuid::Uuid::now_v7()).collect(),
        week: Vec::new(),
        today_count: 0,
        period_billable_minutes: 0,
        period_billable_cents: 0,
        unbilled_minutes: 0,
        unbilled_cents: 0,
        own_cycles: 0,
    };
    let db = consume_context::<store::application_store::ApplicationStore>();
    if let Some(id) = actor {
        view.person = store::persons::find_by_id(&db, id)
            .await
            .map_err(server_error)?
            .map(|person| crate::redesign::ShellPerson::of(person, role));
    }
    if clerk {
        return Ok(view);
    }
    let mut projects = store::access::billing_projects_for_lawyer(
        &db,
        actor,
        crate::lawyer_dashboard::store_role(role),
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
    view.own_cycles = store::billing_cycles::for_projects(&pg, &ids)
        .await
        .map_err(server_error)?
        .len();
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
    // One read covers the period, this week, and the last year of the person's unbilled work.
    let from = start.min(week).min(day - chrono::Days::new(365));
    let entries = store::time_entries::for_project_period(&pg, &ids, from, end.max(day))
        .await
        .map_err(server_error)?;
    let cents = |entry: &store::time_entries::TimeEntry| {
        i64::from(entry.minutes) * i64::from(entry.rate_cents_per_hour) / 60
    };
    view.week = (0..7)
        .map(|offset| (week + chrono::Days::new(offset), 0, 0))
        .collect();
    let mut mine: Vec<&store::time_entries::TimeEntry> = Vec::new();
    for entry in &entries {
        let minutes = i64::from(entry.minutes);
        let own = Some(entry.attorney_id) == actor;
        if (start..=end).contains(&entry.performed_on) {
            *totals.entry(entry.project_id).or_default() += minutes;
        }
        if !own {
            continue;
        }
        mine.push(entry);
        if (week..=day).contains(&entry.performed_on) {
            view.week_minutes += minutes;
            for slot in view
                .week
                .iter_mut()
                .filter(|(d, _, _)| *d == entry.performed_on)
            {
                if entry.billable {
                    slot.1 += minutes;
                } else {
                    slot.2 += minutes;
                }
            }
        }
        if entry.performed_on == day {
            view.today_minutes += minutes;
            view.today_count += 1;
        }
        if entry.billable && (start..=end).contains(&entry.performed_on) {
            view.period_billable_minutes += minutes;
            view.period_billable_cents += cents(entry);
        }
        if matches!(
            entry.billing_status,
            store::time_entries::BillingStatus::Unbilled
        ) {
            view.unbilled_minutes += minutes;
            if entry.billable {
                view.unbilled_cents += cents(entry);
            }
        }
    }
    mine.sort_by_key(|e| std::cmp::Reverse((e.performed_on, e.inserted_at)));
    view.recent = mine
        .into_iter()
        .filter_map(|entry| {
            let project = matter_index.get(&entry.project_id)?;
            Some(RecentEntry {
                matter_code: project.code.clone(),
                matter_name: project.name.clone(),
                day: entry.performed_on,
                description: entry.description.clone(),
                minutes: entry.minutes,
                locked: !matches!(
                    entry.billing_status,
                    store::time_entries::BillingStatus::Unbilled
                ),
                id: entry.id,
                activity: entry.activity.clone(),
                billable: entry.billable,
            })
        })
        .take(7)
        .collect();
    view.minutes = totals.values().sum();
    let rates = match actor {
        Some(actor) => store::attorney_rates::resolve_hourly_rates_cents(&pg, actor, &ids, day)
            .await
            .map_err(server_error)?,
        None => std::collections::HashMap::new(),
    };
    let principal_of = crate::billing_entry::principal_firms(actor).await;
    let active = store::projects::active_project_ids(&projects)
        .await
        .map_err(server_error)?;
    view.projects = projects
        .into_iter()
        .map(|p| Matter {
            active: active.contains(&p.id),
            rate: rates.get(&p.id).copied(),
            priceable: p.firm_id.is_some_and(|firm| principal_of.contains(&firm)),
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
            if let Some(ref matter) = matter { span { aria_current: "page", "{matter} · Billing" } }
            a { href: "/app/projects", "Matters" }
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
        _ => {
            rsx! { main { h1 { "Billing dashboard" } p { role: "alert", "Billing is unavailable. Check the date range and try again." } a { href: PATH, "Return to billing" } } }
        }
    }
}

use crate::billing_entry::{day_label, dollars, hours};

impl Dashboard {
    fn entry_form(&self) -> crate::billing_entry::EntryForm {
        crate::billing_entry::EntryForm {
            csrf: self.csrf.clone(),
            name: self
                .person
                .as_ref()
                .map_or_else(|| "You".into(), |p| p.name.clone()),
            day: self.day,
            row_ids: self.row_ids.clone(),
            matters: self
                .projects
                .iter()
                .filter(|m| m.active)
                .map(|m| crate::billing_entry::EntryMatter {
                    code: m.code.clone(),
                    name: m.name.clone(),
                    rate_cents: m.rate,
                    priceable: m.priceable,
                })
                .collect(),
            return_to: PATH.into(),
        }
    }
}

#[allow(clippy::too_many_lines)] // One dashboard has one period and action context.
fn dashboard_body(view: &Dashboard) -> Element {
    use chrono::Datelike;
    let can_add = view.projects.iter().any(|matter| matter.active);
    let entry = crate::lawyer_dashboard::billing::PATH;
    let month_start = view.day.with_day(1).unwrap_or(view.day);
    let invoice_day = month_start
        .checked_add_months(chrono::Months::new(1))
        .unwrap_or(view.day);
    let custom = view.start != month_start || view.end != view.day;
    let days_left = (invoice_day - view.day).num_days();
    // The monthly period runs to the month's last day, as the prototype shows it.
    let period_end_shown = if custom {
        view.end
    } else {
        invoice_day.pred_opt().unwrap_or(view.end)
    };
    let name = view.person.as_ref().map_or("", |p| p.name.as_str());
    let first = name.split_whitespace().next().unwrap_or("");
    let initials = crate::redesign::initials(name);
    let target = 30 * 60;
    let week_pct = (view.week_minutes * 100 / target).min(100);
    let period_end = if custom { view.end } else { invoice_day };
    let span = (period_end - view.start).num_days().max(1);
    let elapsed = (view.day - view.start).num_days().clamp(0, span);
    let period_pct = elapsed * 100 / span;
    let max_day = view
        .week
        .iter()
        .map(|(_, b, n)| b + n)
        .max()
        .unwrap_or(0)
        .max(8 * 60);
    let mut top: Vec<_> = view.projects.iter().filter(|m| m.minutes > 0).collect();
    top.sort_by_key(|m| std::cmp::Reverse(m.minutes));
    top.truncate(5);
    let top_max = top.first().map_or(1, |m| m.minutes.max(1));
    let yesterday = view.day.pred_opt().unwrap_or(view.day);
    rsx! {
        document::Title { "Billing · Navigator" }
        document::Stylesheet { href: crate::billing_entry::STYLESHEET_HREF }
        document::Script { src: crate::billing_entry::SCRIPT_SRC, defer: true }
        crate::redesign::Shell {
            destinations: crate::app_chrome::app_destinations(view.role),
            active: "Billing",
            person: view.person.clone(),
            firms: crate::redesign::ShellFirms { path: PATH.into(), ..Default::default() },
            alerts: view.pending.len(),
            subnav: crate::billing_entry::subnav("Dashboard"),
            div { class: "billing-embed", div { class: "billing-app", "data-today": "{view.day}", div { class: "main",
                {crate::billing_entry::billing_bar("Dashboard", !view.clerk && can_add)}
                div { class: "content",
                div { class: "page-head",
                    div { h1 { "data-greet-name": "{first}", "Hello, {first}" } p { {view.day.format("%A, %B %-d").to_string()} } }
                }
                if view.clerk {
                    div { class: "card", div { class: "card-body", "Open Matters to work on your assigned matters." } }
                } else {
                    if let Some(error) = &view.error { div { class: "card", role: "alert", style: "margin-bottom:14px", div { class: "card-body", style: "color:var(--red)", "{error}" } } }
                    if let Some(flash) = &view.flash { div { class: "card", role: "status", style: "margin-bottom:14px", div { class: "card-body", "{flash}" } } }
                    div { class: "card period", style: "margin-bottom:18px",
                        div { class: "card-body", style: "display:flex;gap:24px;align-items:center;flex-wrap:wrap",
                            div { style: "flex:1;min-width:240px",
                                div { class: "eyebrow", if custom { "Selected period" } else { "Current billing period · monthly" } }
                                div { style: "font-size:17px;font-weight:600;margin-top:6px",
                                    {format!("{} – {} ", view.start.format("%b %-d"), period_end_shown.format("%b %-d"))}
                                    if !custom { span { class: "muted", style: "font-weight:500", {format!("· invoices go out {}", invoice_day.format("%b %-d"))} } }
                                }
                                div { class: "meter", style: "max-width:520px", i { style: "width:{period_pct}%" } }
                                div { class: "help",
                                    if !custom { {format!("{days_left} day{} left to review before invoices go out. ", if days_left == 1 { "" } else { "s" })} }
                                    "Edit your entries on Time entries until they go on an invoice; then they are locked."
                                    if view.own_cycles > 0 {
                                        " "
                                        a { href: crate::billing_pages::MATTERS_PATH, {format!("{} matter{} bill{} on {} own cycle.", view.own_cycles, if view.own_cycles == 1 { "" } else { "s" }, if view.own_cycles == 1 { "s" } else { "" }, if view.own_cycles == 1 { "its" } else { "their" })} }
                                    }
                                }
                                details { class: "help", style: "margin-top:6px",
                                    summary { style: "cursor:pointer", "Change dates" }
                                    form { method: "get", action: PATH, "aria-label": "Billing period", style: "display:flex;gap:8px;align-items:center;flex-wrap:wrap;margin-top:6px",
                                        input { class: "field", style: "width:auto", name: "start", r#type: "date", value: "{view.start}", required: true, "aria-label": "From" }
                                        span { class: "muted", "–" }
                                        input { class: "field", style: "width:auto", name: "end", r#type: "date", value: "{view.end}", required: true, "aria-label": "Through" }
                                        button { class: "btn sm", "Apply" }
                                        if custom { a { class: "btn sm ghost", href: PATH, "This month" } }
                                    }
                                }
                            }
                            div { style: "text-align:right",
                                div { class: "muted", style: "font-size:12.5px", "Your unbilled work" }
                                div { style: "font-size:22px;font-weight:600", "{hours(view.unbilled_minutes)} h · {dollars(view.unbilled_cents)}" }
                                div { style: "display:flex;gap:6px;justify-content:flex-end;margin-top:8px;flex-wrap:wrap",
                                    a { class: "btn sm", href: crate::billing_pages::INVOICES_PATH, "Invoices" }
                                    a { class: "btn sm", href: "{entry}?day={view.day}", "Review my entries ›" }
                                }
                            }
                        }
                    }
                    div { class: "stats",
                        div { class: "card stat", div { class: "k", "Today" } div { class: "v", "{hours(view.today_minutes)}" small { "h" } } div { class: "d", "{view.today_count} entries" } }
                        div { class: "card stat", div { class: "k", "This week" } div { class: "v", "{hours(view.week_minutes)}" small { "/ 30.0 h" } } div { class: "meter", i { style: "width:{week_pct}%" } } }
                        div { class: "card stat", div { class: "k", "Billable this period" } div { class: "v", "{dollars(view.period_billable_cents)}" } div { class: "d", "{hours(view.period_billable_minutes)} billable hours" } }
                        div { class: "card stat", div { class: "k", "Firm unbilled (WIP)" } div { class: "v", "{dollars(view.work_in_progress)}" } div { class: "d", "Not yet invoiced · {dollars(view.outstanding)} outstanding" } }
                    }
                    div { class: "grid-2",
                        div { class: "stack",
                            div { class: "card",
                                div { class: "card-head", h2 { "Quick entry" } span { class: "sub", "Logged to {name}" }
                                    div { class: "right", button { class: "btn sm ghost", r#type: "button", "data-new-entry": "true", "More details" } }
                                }
                                div { class: "card-body",
                                    if !can_add { div { class: "muted", "You have no matters available for billing." } }
                                    else {
                                        form { class: "quick", id: "quick", method: "post", action: PATH, autocomplete: "off",
                                            input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                                            input { r#type: "hidden", name: "request_id", value: "{view.request_id}" }
                                            select { class: "field", name: "project", "aria-label": "Matter",
                                                option { value: "", "Choose a matter" }
                                                for matter in view.projects.iter().filter(|matter| matter.active) { option { value: "{matter.code}", "data-rate": matter.rate.map(|r| r.to_string()), "{matter.name}" } }
                                            }
                                            input { r#type: "hidden", name: "day", id: "quick-day", value: "{view.day}" }
                                            input { r#type: "hidden", name: "activity", value: "" }
                                            input { class: "field", name: "description", id: "quick-desc", placeholder: "Description of the work", maxlength: 500, required: true }
                                            input { class: "field num", name: "hours", id: "quick-hours", placeholder: "0.0", inputmode: "decimal", style: "text-align:center;font-weight:600", required: true, maxlength: 32 }
                                            button { class: "btn primary", style: "height:40px", "Add" }
                                        }
                                        div { class: "quick-meta",
                                            div { class: "seg", id: "quick-date",
                                                button { r#type: "button", class: "on", "data-d": "{view.day}", "Today" }
                                                button { r#type: "button", "data-d": "{yesterday}", "Yesterday" }
                                            }
                                            div { class: "chips", for t in [1, 2, 3, 5, 10] { button { r#type: "button", class: "chip", "data-quick-hours": "{hours(t * 6)}", "{hours(t * 6)}" } } }
                                            span { id: "quick-hint", "Hours in tenths: 1.2, 1:15 or 75m" }
                                        }
                                    }
                                }
                            }
                            div { class: "card",
                                div { class: "card-head", h2 { "This week" }
                                    span { class: "sub", {format!("{} – {}", view.week.first().map_or(String::new(), |w| w.0.format("%b %-d").to_string()), view.week.last().map_or(String::new(), |w| w.0.format("%b %-d").to_string()))} }
                                    div { class: "right legend", span { i { style: "background:var(--navy)" } "Billable" } span { i { style: "background:var(--sand)" } "Non-billable" } }
                                }
                                div { class: "card-body",
                                    div { class: "week",
                                        for (d, b, n) in view.week.iter().copied() {
                                            div { class: if d == view.day { "col today" } else { "col" },
                                                div { class: "val", if b + n > 0 { "{hours(b + n)}" } }
                                                div { class: "bar", style: format!("height:{}%", (((b + n) * 100) / max_day).max(3)),
                                                    i { class: "b", style: format!("height:{}%", if b + n > 0 { b * 100 / (b + n) } else { 0 }) }
                                                    i { class: "n", style: format!("height:{}%", if b + n > 0 { n * 100 / (b + n) } else { 0 }) }
                                                }
                                                div { class: "lbl", {d.format("%a").to_string()} }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "stack",
                            if !view.pending.is_empty() {
                                div { class: "card", id: "billing-proposals-review",
                                    div { class: "card-head", h2 { "Awaiting your review" } span { class: "sub", "Time Navigator found, or that needs a rate" } }
                                    form { method: "post", action: PATH,
                                        input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                                        input { r#type: "hidden", name: "action", value: "approve" }
                                        div { class: "entries",
                                            for row in &view.pending {
                                                if row.source == "jujutsu" {
                                                    a { class: "erow compact", href: "/app/projects/{row.code}/billing",
                                                        span { class: "avatar sm", "{initials}" }
                                                        div { class: "what", div { class: "m", "{row.matter}" } div { class: "d", "Jujutsu change · review on the matter" }
                                                            div { class: "muted", style: "font-size:11.5px;margin-top:2px", span { "data-day": "{row.day}", "{day_label(view.day, row.day)}" } } }
                                                        div { class: "h num", "{hours(i64::from(row.minutes))}" }
                                                    }
                                                } else {
                                                    label { class: "erow compact",
                                                        input { r#type: "checkbox", name: "selection", value: "{row.project}/{row.id}", "aria-label": "Select {row.matter}, {row.day}" }
                                                        div { class: "what", div { class: "m", "{row.matter}" } div { class: "d", "{row.narrative}" }
                                                            div { class: "muted", style: "font-size:11.5px;margin-top:2px", span { "data-day": "{row.day}", "{day_label(view.day, row.day)}" } } }
                                                        div { class: "h num", "{hours(i64::from(row.minutes))}" }
                                                    }
                                                }
                                            }
                                        }
                                        if view.pending.iter().any(|r| r.source != "jujutsu") {
                                            div { class: "card-body", style: "display:flex;gap:8px;align-items:center;justify-content:flex-end;flex-wrap:wrap",
                                                select { class: "field", style: "width:auto", name: "decision", "aria-label": "Disposition",
                                                    option { value: "bill", "Billable" } option { value: "no_charge", "No charge" }
                                                }
                                                button { class: "btn primary sm", "Approve selected" }
                                            }
                                        }
                                    }
                                }
                            }
                            div { class: "card", id: "billing-dashboard-recent",
                                div { class: "card-head", h2 { "Your recent entries" } div { class: "right", a { class: "btn sm ghost", href: "{entry}?day={view.day}", "View all" } } }
                                div { class: "entries",
                                    if view.recent.is_empty() { div { class: "empty", b { "No entries yet" } "Add your first one above." } }
                                    for item in &view.recent {
                                        a { class: "erow compact", href: "/app/projects/{item.matter_code}/billing",
                                            "data-edit-id": (!item.locked).then(|| item.id.to_string()),
                                            "data-edit-day": "{item.day}",
                                            "data-edit-hours": "{hours(i64::from(item.minutes))}",
                                            "data-edit-desc": "{item.description}",
                                            "data-edit-act": item.activity.clone().unwrap_or_default(),
                                            "data-edit-billable": "{item.billable}",
                                            "data-edit-matter": "{item.matter_name}",
                                            "data-facts": item.locked.then(|| crate::item_drawer::facts("Time entry · locked", &item.description, &[
                                                ("Date", &item.day.format("%B %-d, %Y").to_string()),
                                                ("Hours", &hours(i64::from(item.minutes))),
                                                ("Activity", item.activity.as_deref().unwrap_or_default()),
                                                ("Matter", &item.matter_name),
                                            ], "Open matter billing")),
                                            span { class: "avatar sm", "{initials}" }
                                            div { class: "what", div { class: "m", "{item.matter_name}" } div { class: "d", "{item.description}" }
                                                div { class: "muted", style: "font-size:11.5px;margin-top:2px", span { "data-day": "{item.day}", "{day_label(view.day, item.day)}" } if item.locked { " · locked" } }
                                            }
                                            div { class: "h num", "{hours(i64::from(item.minutes))}" }
                                        }
                                    }
                                }
                            }
                            div { class: "card",
                                div { class: "card-head", h2 { "Your top matters" } span { class: "sub", "this period" } }
                                div { class: "card-body",
                                    if top.is_empty() { div { class: "muted", "No time this period yet." } }
                                    for m in top {
                                        a { href: "/app/projects/{m.code}/billing", style: "display:block;padding:8px 0",
                                            div { style: "display:flex;justify-content:space-between;gap:10px",
                                                span { style: "font-weight:500;white-space:nowrap;overflow:hidden;text-overflow:ellipsis", "{m.name}" }
                                                b { class: "num", "{hours(m.minutes)} h" }
                                            }
                                            div { class: "hbar", i { style: "width:{m.minutes * 100 / top_max}%" } }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if can_add { {crate::billing_entry::drawers(&view.entry_form())} }
                    if !view.clerk { {crate::billing_entry::edit_drawer(&view.csrf, PATH)} }
                }
                }
            } } }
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
                active: true,
                name: "Example matter".into(),
                code: "example".into(),
                minutes: 18,
                rate: None,
                priceable: false,
            }],
            person: None,
            row_ids: vec![uuid::Uuid::nil(); 12],
            week: Vec::new(),
            today_count: 1,
            period_billable_minutes: 18,
            period_billable_cents: 7500,
            unbilled_minutes: 18,
            unbilled_cents: 7500,
            own_cycles: 0,
        };
        let lawyer = dioxus_ssr::render_element(dashboard_body(&view));
        assert!(lawyer.contains("/app/projects/example/billing"));
        assert!(lawyer.contains("0.3 h"), "{lawyer}");
        assert!(lawyer.contains("Save entry") && lawyer.contains("Quick entry"));
        view.clerk = true;
        let clerk = dioxus_ssr::render_element(dashboard_body(&view));
        assert!(clerk.contains("assigned matters"));
        assert!(!clerk.contains("/app/projects/example/billing"));
        assert!(!clerk.contains("Save entry"));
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
                locked: false,
                id: uuid::Uuid::nil(),
                activity: Some("Drafting".into()),
                billable: true,
            }],
            work_in_progress: 2500,
            outstanding: 0,
            csrf: "synthetic-csrf".into(),
            timer: Some("example".into()),
            flash: Some("Entry added.".into()),
            error: Some("Choose a date range of up to one year.".into()),
            projects: vec![Matter {
                active: true,
                name: "Example matter".into(),
                code: "example".into(),
                minutes: 125,
                rate: None,
                priceable: false,
            }],
            person: None,
            row_ids: vec![uuid::Uuid::nil(); 12],
            week: Vec::new(),
            today_count: 1,
            period_billable_minutes: 0,
            period_billable_cents: 0,
            unbilled_minutes: 0,
            unbilled_cents: 0,
            own_cycles: 0,
        };
        let html = render_body(&view);
        // The timer is its own component now (it loads the matters it can start on), so the bar renders no stale link.
        assert!(!html.contains("class=\"timer running\""));
        assert!(html.contains("Entry added."));
        assert!(html.contains("Choose a date range of up to one year."));
        assert!(html.contains("Draft the motion"));
        assert!(
            html.contains(r#"data-edit-act="Drafting""#) && html.contains(r#"id="edit-form""#),
            "an unbilled entry is edited in the drawer: {html}"
        );
        // Hours in tenths, as the billing prototype shows them: today 61 minutes, this week 120, the matter 125.
        assert!(html.contains("1.0"));
        assert!(html.contains("2.0"));
        assert!(html.contains("2.1 h"));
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
        assert!(html.contains("No entries yet"));
        assert!(html.contains("You have no matters available for billing."));
        assert!(!html.contains("Add entry"));
        assert!(!html.contains("timer running"));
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
        assert!(matter.contains("Example matter · Billing"));
        assert!(matter.contains("href=\"/app/inbox\""));
        assert!(matter.contains("href=\"/app/team\""));
    }

    /// Two logged entries (one billable), a running timer, and one proposal awaiting the lawyer's review.
    #[cfg(feature = "server")]
    async fn seed_time(
        pg: &store::postgres::PostgresDb,
        matter: uuid::Uuid,
        lawyer: uuid::Uuid,
        today: chrono::NaiveDate,
    ) {
        use store::time_entries::{NewTimeEntry, TimeEntrySource};
        for (minutes, billable) in [(90, true), (30, false)] {
            store::time_entries::create(
                pg,
                matter,
                lawyer,
                &NewTimeEntry {
                    attorney_id: lawyer,
                    performed_on: today,
                    minutes,
                    description: format!("Synthetic {minutes} minutes"),
                    activity: None,
                    billable,
                    rate_cents_per_hour: 20_000,
                    source: TimeEntrySource::Manual,
                },
            )
            .await
            .unwrap();
        }
        store::timers::start_timer(pg, lawyer, matter, None)
            .await
            .unwrap();
        store::time_proposals::add(
            pg,
            matter,
            lawyer,
            &store::time_proposals::NewProposal {
                request_id: uuid::Uuid::now_v7(),
                timekeeper_id: lawyer,
                performed_on: today,
                minutes: 45,
                narrative: "Synthetic proposed review".into(),
                activity: None,
            },
        )
        .await
        .unwrap();
    }

    /// The dashboard totals the signed-in lawyer's own time across their matters: today, this week, the period and
    /// what is not yet invoiced, with their timer and the entries awaiting their review.
    #[cfg(feature = "server")]
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One seeded matter, read through each view.
    async fn the_dashboard_totals_the_lawyers_own_time() {
        use crate::people::ViewerRole;
        use crate::workspace_agenda::server_harness::serve;
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "billing-dashboard").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Dashboard matter").await;
            store::test_support::seed_signed_onboarding(&db, matter.id, lawyer).await;
            store::projects::designate_dri(
                &db,
                matter.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let today = chrono::Utc::now().date_naive();
            seed_time(&pg, matter.id, lawyer, today).await;

            let view = serve(
                ViewerRole::Admin,
                Some(lawyer),
                "flash=Saved",
                db.clone(),
                dashboard(),
            )
            .await
            .unwrap();
            assert!(!view.clerk);
            assert_eq!(view.flash.as_deref(), Some("Saved"));
            assert_eq!((view.today_minutes, view.today_count), (120, 2));
            assert_eq!(view.week_minutes, 120);
            assert_eq!(view.period_billable_minutes, 90);
            assert_eq!(view.period_billable_cents, 30_000);
            assert_eq!((view.unbilled_minutes, view.unbilled_cents), (120, 30_000));
            assert_eq!(view.timer.as_deref(), Some(matter.code.as_str()));
            assert_eq!(view.recent.len(), 2);
            assert_eq!(view.projects.len(), 1);
            assert_eq!(view.projects[0].minutes, 120);
            assert!(view
                .week
                .iter()
                .any(|(day, billable, other)| *day == today && *billable == 90 && *other == 30));
            let html = dioxus_ssr::render_element(dashboard_body(&view));
            assert!(
                html.contains("Dashboard matter") && html.contains("Synthetic 90 minutes"),
                "{html}"
            );
            assert_eq!(view.pending.len(), 1);
            assert_eq!(view.pending[0].minutes, 45);
            assert!(
                html.contains("Awaiting your review") && html.contains("Synthetic proposed review"),
                "{html}"
            );

            let clerk = serve(ViewerRole::Clerk, Some(lawyer), "", db.clone(), dashboard())
                .await
                .unwrap();
            assert!(clerk.clerk && clerk.projects.is_empty());
            let nobody = serve(ViewerRole::Admin, None, "", db.clone(), dashboard())
                .await
                .unwrap();
            assert!(nobody.projects.is_empty() && nobody.timer.is_none());
            assert_eq!(nobody.week_minutes, 0);
            let too_long = serve(
                ViewerRole::Admin,
                Some(lawyer),
                "start=2020-01-01&end=2026-01-01",
                db.clone(),
                dashboard(),
            )
            .await;
            assert!(too_long.is_err());
            let client = serve(
                ViewerRole::Client,
                Some(lawyer),
                "",
                db.clone(),
                dashboard(),
            )
            .await;
            assert!(client.is_err());

            // A written-off entry is locked and leaves the unbilled total, and a colleague's time counts for the matter
            // only.
            let second = seed_project_on_firm(&db, Some(firm), "Busier matter").await;
            store::test_support::seed_signed_onboarding(&db, second.id, lawyer).await;
            store::projects::designate_dri(
                &db,
                second.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let colleague = store::test_support::dri_person(&db).await;
            store::projects::add_participation(&db, second.id, colleague, "lawyer")
                .await
                .unwrap();
            for attorney in [lawyer, colleague] {
                let entry = store::time_entries::create(
                    &pg,
                    second.id,
                    lawyer,
                    &store::time_entries::NewTimeEntry {
                        attorney_id: attorney,
                        performed_on: today,
                        minutes: 180,
                        description: "Synthetic resolved work".into(),
                        activity: Some("L110".into()),
                        billable: true,
                        rate_cents_per_hour: 20_000,
                        source: store::time_entries::TimeEntrySource::Manual,
                    },
                )
                .await
                .unwrap();
                store::time_entries::write_off(&pg, entry.id, lawyer, "Synthetic courtesy")
                    .await
                    .unwrap();
            }
            // Last month's time is unbilled, though outside this week, and the matter's own rate fills the quick entry.
            store::time_entries::create(
                &pg,
                matter.id,
                lawyer,
                &store::time_entries::NewTimeEntry {
                    attorney_id: lawyer,
                    performed_on: today - chrono::Days::new(40),
                    minutes: 60,
                    description: "Synthetic earlier work".into(),
                    activity: None,
                    billable: false,
                    rate_cents_per_hour: 0,
                    source: store::time_entries::TimeEntrySource::Manual,
                },
            )
            .await
            .unwrap();
            store::attorney_rates::set_hourly_rate(
                &pg,
                store::attorney_rates::NewAttorneyRate {
                    person_id: lawyer,
                    project_id: Some(matter.id),
                    hourly_rate_cents: 32_500,
                    effective_on: today,
                },
            )
            .await
            .unwrap();
            for project in [matter.id, second.id] {
                store::billing_cycles::set(
                    &pg,
                    project,
                    lawyer,
                    store::billing_cycles::Cycle {
                        cadence: store::billing_cycles::Cadence::Biweekly,
                        starts_on: today,
                    },
                )
                .await
                .unwrap();
                let view = serve(ViewerRole::Admin, Some(lawyer), "", db.clone(), dashboard())
                    .await
                    .unwrap();
                let shown = dioxus_ssr::render_element(dashboard_body(&view));
                assert!(shown.contains(if project == matter.id {
                    "1 matter bills on its own cycle."
                } else {
                    "2 matters bill on their own cycle."
                }));
                assert!(shown.contains("Time entry · locked") && shown.contains("L110"));
                assert!(shown.contains(r#"data-rate="32500""#), "{shown}");
                assert_eq!((view.today_minutes, view.unbilled_minutes), (300, 180));
                let minutes: Vec<_> = view.projects.iter().map(|p| p.minutes).collect();
                assert_eq!(minutes, [360, 120]);
            }
        })
        .await;
    }
}
