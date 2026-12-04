//! Billing's Matters, Invoices, Reports and Settings pages in the redesign, after the billing prototype
//! (`mattersView`, `invoicesView`, `reportsView` and `settingsView` in `guieb-shook/billing/v1/app.js`).
//!
//! Each page reads Navigator's own records for the matters the person may see: Time Entries, Matter Invoices,
//! pending Matter Billing Batches, and Attorney Rates. Actions on one matter (generating or sending an invoice,
//! recording a payment, filing a legal plan claim, setting a rate) stay on that matter's Finances tab, which every
//! row links to.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::billing_entry::{day_label, dollars, dollars_cents, hours, EntryForm, EntryMatter};
use crate::people::ViewerRole;

pub const MATTERS_PATH: &str = "/app/portal/matters";
pub const INVOICES_PATH: &str = "/app/portal/invoices";
pub const REPORTS_PATH: &str = "/app/portal/reports";
pub const SETTINGS_PATH: &str = "/app/portal/settings";
pub use crate::billing_expenses::PATH as EXPENSES_PATH;

/// One matter's billing cycle and the period it is in today.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct CycleRow {
    code: String,
    /// `monthly` or `biweekly`.
    cadence: String,
    starts_on: chrono::NaiveDate,
    /// Set on this matter, rather than the default (monthly from the 1st).
    own: bool,
    describe: String,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
    invoice_on: chrono::NaiveDate,
}

/// What every billing page shares: the shell, the billing bar and the new-entry drawers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Common {
    role: ViewerRole,
    today: chrono::NaiveDate,
    actor: Uuid,
    person: Option<crate::redesign::ShellPerson>,
    timer: Option<String>,
    csrf: String,
    row_ids: Vec<Uuid>,
    matters: Vec<EntryMatter>,
    /// Each matter's billing cycle, in the order of `matters`.
    cycles: Vec<CycleRow>,
}

impl Common {
    fn cycle(&self, code: &str) -> Option<&CycleRow> {
        self.cycles.iter().find(|c| c.code == code)
    }
}

/// One Time Entry, reduced to what the billing pages total.
#[cfg(feature = "server")]
#[derive(Clone, Debug)]
struct Entry {
    project: Uuid,
    attorney: Uuid,
    day: chrono::NaiveDate,
    minutes: i64,
    billable: bool,
    cents: i64,
    unbilled: bool,
    invoiced: bool,
}

#[cfg(feature = "server")]
struct Loaded {
    common: Common,
    projects: Vec<store::projects::Project>,
    pg: store::postgres::PostgresDb,
    db: store::application_store::ApplicationStore,
}

#[cfg(feature = "server")]
async fn load() -> Result<Loaded, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    let role = crate::admin_listing::require_lawyer().await?;
    let actor = crate::admin_listing::injected_person_id()
        .await
        .ok_or_else(|| ServerFnError::new("A signed-in attorney is required."))?;
    let db = consume_context::<store::application_store::ApplicationStore>();
    let brand = crate::app_chrome::request_brand().await;
    let mut projects = store::access::visible_lawyer_projects_for_brand(
        &db,
        Some(actor),
        crate::lawyer_dashboard::store_role(role),
        brand.as_str(),
    )
    .await
    .map_err(server_error)?;
    projects.sort_by(|a, b| (&a.name, &a.code).cmp(&(&b.name, &b.code)));
    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(server_error)?;
    let today = chrono::Utc::now().date_naive();
    let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
    let rates = store::attorney_rates::resolve_hourly_rates_cents(&pg, actor, &ids, today)
        .await
        .map_err(server_error)?;
    let timer = store::timers::running_for_person(&pg, actor)
        .await
        .map_err(server_error)?
        .and_then(|t| {
            projects
                .iter()
                .find(|p| p.id == t.project_id)
                .map(|p| p.code.clone())
        });
    let person = store::persons::find_by_id(&db, actor)
        .await
        .map_err(server_error)?
        .map(|p| crate::redesign::ShellPerson::of(p, role));
    let axum::Extension(csrf) =
        FullstackContext::extract::<axum::Extension<crate::csrf::CsrfToken>, _>().await?;
    let own = store::billing_cycles::for_projects(&pg, &ids)
        .await
        .map_err(server_error)?;
    let cycles = projects
        .iter()
        .map(|p| {
            let cycle = own.get(&p.id).copied().unwrap_or_default();
            let period = cycle.period(today);
            CycleRow {
                code: p.code.clone(),
                cadence: cycle.cadence.as_str().into(),
                starts_on: cycle.starts_on,
                own: own.contains_key(&p.id),
                describe: cycle.describe(),
                start: period.start,
                end: period.end,
                invoice_on: period.invoice_on,
            }
        })
        .collect();
    let matters = projects
        .iter()
        .map(|p| EntryMatter {
            code: p.code.clone(),
            name: p.name.clone(),
            rate_cents: rates.get(&p.id).copied(),
        })
        .collect();
    Ok(Loaded {
        common: Common {
            role,
            today,
            actor,
            person,
            timer,
            csrf: csrf.0,
            row_ids: (0..11).map(|_| Uuid::now_v7()).collect(),
            matters,
            cycles,
        },
        projects,
        pg,
        db,
    })
}

/// Every entry on these matters between `from` and `today`.
#[cfg(feature = "server")]
async fn entries(loaded: &Loaded, from: chrono::NaiveDate) -> Result<Vec<Entry>, ServerFnError> {
    use store::time_entries::BillingStatus;
    let ids: Vec<_> = loaded.projects.iter().map(|p| p.id).collect();
    Ok(
        store::time_entries::for_project_period(&loaded.pg, &ids, from, loaded.common.today)
            .await
            .map_err(crate::lawyer_project_detail::server_error)?
            .into_iter()
            .map(|e| {
                let written_off = matches!(e.billing_status, BillingStatus::WrittenOff { .. });
                Entry {
                    project: e.project_id,
                    attorney: e.attorney_id,
                    day: e.performed_on,
                    minutes: i64::from(e.minutes),
                    billable: e.billable,
                    cents: if e.billable && !written_off {
                        store::time_entries::entry_amount_cents(e.minutes, e.rate_cents_per_hour)
                    } else {
                        0
                    },
                    unbilled: matches!(e.billing_status, BillingStatus::Unbilled),
                    invoiced: matches!(e.billing_status, BillingStatus::Invoiced { .. }),
                }
            })
            .collect(),
    )
}

/// The page frame: the shell with Billing's pages, the billing bar, and the drawers.
fn frame(common: &Common, crumb: &str, sub: &str, path: &str, body: Element) -> Element {
    let form = EntryForm {
        csrf: common.csrf.clone(),
        name: common
            .person
            .as_ref()
            .map_or_else(|| "You".into(), |p| p.name.clone()),
        day: common.today,
        row_ids: common.row_ids.clone(),
        matters: common.matters.clone(),
        return_to: crate::lawyer_dashboard::billing::PATH.into(),
    };
    let can_add = !common.matters.is_empty();
    rsx! {
        document::Title { "{crumb} · Billing · Navigator" }
        document::Stylesheet { href: "/public/css/billing-redesign.css" }
        document::Script { src: "/public/js/billing-redesign.js", defer: true }
        crate::redesign::Shell {
            destinations: crate::app_chrome::app_destinations(common.role),
            active: "Billing",
            person: common.person.clone(),
            firms: crate::redesign::ShellFirms { path: path.into(), ..Default::default() },
            alerts: 0,
            subnav: crate::billing_entry::subnav(sub),
            div { class: "billing-embed", div { class: "billing-app", "data-today": "{common.today}", div { class: "main",
                {crate::billing_entry::billing_bar(crumb, can_add)}
                div { class: "content",
                    {body}
                    if can_add { {crate::billing_entry::drawers(&form)} }
                }
            } } }
        }
    }
}

fn unavailable(title: &str) -> Element {
    rsx! { main { h1 { "{title}" } p { role: "alert", "Billing is unavailable." } } }
}

// ---------------------------------------------------------------- Expenses

/// One expense on a matter the person may see.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ExpenseLine {
    code: String,
    matter: String,
    day: chrono::NaiveDate,
    payee: String,
    description: String,
    category: String,
    cents: i64,
    /// `unbilled`, `reserved`, `invoiced` or `resolved`.
    billing: String,
    receipt: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExpensesView {
    common: Common,
    key: Uuid,
    /// `unbilled` or `all`.
    show: String,
    /// What the last save did, and what to fix when it was refused.
    flash: Option<String>,
    error: Option<String>,
    rows: Vec<ExpenseLine>,
}

#[server]
pub async fn get_billing_expenses() -> Result<ExpensesView, ServerFnError> {
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Query {
        show: Option<String>,
        flash: Option<String>,
        error: Option<String>,
    }
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Query>, _>().await?;
    let loaded = load().await?;
    let ids: Vec<_> = loaded.projects.iter().map(|p| p.id).collect();
    let show = if query.show.as_deref() == Some("all") {
        "all"
    } else {
        "unbilled"
    };
    let mut rows: Vec<ExpenseLine> =
        store::project_costs::for_expense_review(&loaded.pg, &ids, show == "unbilled")
            .await
            .map_err(crate::lawyer_project_detail::server_error)?
            .into_iter()
            .filter_map(|c| {
                let p = loaded.projects.iter().find(|p| p.id == c.project_id)?;
                Some(ExpenseLine {
                    code: p.code.clone(),
                    matter: p.name.clone(),
                    day: c.occurred_on,
                    payee: c.payee,
                    description: c.description,
                    category: c.category.label().into(),
                    cents: c.amount_cents,
                    billing: c.billing_status,
                    receipt: c.receipt_id,
                })
            })
            .collect();
    rows.sort_by(|a, b| b.day.cmp(&a.day).then_with(|| a.matter.cmp(&b.matter)));
    Ok(ExpensesView {
        common: loaded.common,
        key: Uuid::now_v7(),
        show: show.into(),
        flash: query.flash,
        error: query.error,
        rows,
    })
}

#[component]
pub fn BillingExpenses() -> Element {
    let view = use_server_future(get_billing_expenses)?;
    let view = view.read();
    match &*view {
        Some(Ok(view)) => expenses_body(view),
        _ => unavailable("Expenses"),
    }
}

fn expense_status(billing: &str) -> (&'static str, &'static str) {
    match billing {
        "reserved" => ("draft", "On a draft"),
        "invoiced" => ("sent", "Invoiced"),
        "resolved" => ("draft", "Resolved"),
        _ => ("partial", "Unbilled"),
    }
}

fn expenses_body(view: &ExpensesView) -> Element {
    let unbilled: i64 = view
        .rows
        .iter()
        .filter(|r| r.billing == "unbilled")
        .map(|r| r.cents)
        .sum();
    let form = crate::billing_expenses::ExpenseForm {
        csrf: view.common.csrf.clone(),
        key: view.key,
        day: view.common.today,
        matters: view.common.matters.clone(),
        return_to: EXPENSES_PATH.into(),
    };
    let tab = |key: &'static str, label: &'static str| {
        let on = view.show == key;
        rsx! { a { href: "{EXPENSES_PATH}?show={key}", class: if on { "on" } else { "" }, "aria-current": if on { "page" } else { "false" }, "{label}" } }
    };
    let body = rsx! {
        div { class: "page-head",
            div { h1 { "Expenses" } p { "Costs the firm paid for a matter, each with its receipt. Unbilled expenses ride the matter’s next invoice." } }
            if !view.common.matters.is_empty() { {crate::billing_expenses::new_expense_button(true)} }
        }
        if let Some(flash) = &view.flash { div { class: "card", role: "status", style: "margin-bottom:14px", div { class: "card-body", "{flash}" } } }
        if let Some(error) = &view.error { div { class: "card", role: "alert", style: "margin-bottom:14px;color:var(--red)", div { class: "card-body", "{error}" } } }
        div { class: "card",
            div { class: "toolbar",
                nav { class: "seg", "aria-label": "Show", {tab("unbilled", "Unbilled")} {tab("all", "All")} }
                span { class: "spacer" }
                span { class: "muted", "Unbilled " b { class: "num", "{dollars_cents(unbilled)}" } }
            }
            table { class: "mtable expense-table",
                thead { tr {
                    th { "Date" } th { "Matter" } th { class: "hide-sm", "Paid to" } th { class: "hide-sm", "Description" } th { class: "hide-sm", "Category" }
                    th { class: "r", "Amount" } th { class: "r hide-sm", "Status" } th { class: "r", "Receipt" }
                } }
                tbody {
                    if view.rows.is_empty() {
                        tr { td { colspan: 8, class: "muted",
                            if view.show == "all" { "No expenses recorded yet." } else { "No unbilled expenses." }
                        } }
                    }
                    for r in &view.rows {
                        tr { "data-href": "/app/projects/{r.code}/finances",
                            td { class: "nowrap", "{r.day.format(\"%b %-d, %Y\")}" }
                            td { class: "mname", a { href: "/app/projects/{r.code}/finances", b { "{r.matter}" } span { "{r.code}" } } }
                            td { class: "hide-sm", "{r.payee}" }
                            td { class: "hide-sm", "{r.description}" }
                            td { class: "hide-sm muted", "{r.category}" }
                            td { class: "r num", "{dollars_cents(r.cents)}" }
                            td { class: "r hide-sm", span { class: "pill inv-{expense_status(&r.billing).0}", "{expense_status(&r.billing).1}" } }
                            td { class: "r",
                                if let Some(id) = r.receipt {
                                    a { href: "/app/projects/{r.code}/documents/{id}", "aria-label": "Receipt for {r.description}", "View" }
                                } else { span { class: "muted", "Missing" } }
                            }
                        }
                    }
                }
            }
        }
        if !view.common.matters.is_empty() { {crate::billing_expenses::drawer(&form)} }
    };
    frame(&view.common, "Expenses", "Expenses", EXPENSES_PATH, body)
}

// ---------------------------------------------------------------- Matters

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MatterRow {
    code: String,
    name: String,
    legal_plan: bool,
    unbilled_minutes: i64,
    unbilled_cents: i64,
    billed_cents: i64,
    all_minutes: i64,
    last: Option<chrono::NaiveDate>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MattersView {
    common: Common,
    q: String,
    rows: Vec<MatterRow>,
}

#[server]
pub async fn get_billing_matters() -> Result<MattersView, ServerFnError> {
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Query {
        q: Option<String>,
    }
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Query>, _>().await?;
    let loaded = load().await?;
    let all = entries(&loaded, loaded.common.today - chrono::Days::new(366 * 5)).await?;
    let q = query.q.unwrap_or_default();
    let needle = q.trim().to_lowercase();
    let mut rows: Vec<MatterRow> = loaded
        .projects
        .iter()
        .filter(|p| p.status != "closed")
        .filter(|p| {
            needle.is_empty()
                || format!("{} {}", p.name, p.code)
                    .to_lowercase()
                    .contains(&needle)
        })
        .map(|p| {
            let es: Vec<_> = all.iter().filter(|e| e.project == p.id).collect();
            MatterRow {
                code: p.code.clone(),
                name: p.name.clone(),
                legal_plan: p.legal_plan_id.is_some(),
                unbilled_minutes: es.iter().filter(|e| e.unbilled).map(|e| e.minutes).sum(),
                unbilled_cents: es.iter().filter(|e| e.unbilled).map(|e| e.cents).sum(),
                billed_cents: es.iter().filter(|e| e.invoiced).map(|e| e.cents).sum(),
                all_minutes: es.iter().map(|e| e.minutes).sum(),
                last: es.iter().map(|e| e.day).max(),
            }
        })
        .collect();
    rows.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.name.cmp(&b.name)));
    Ok(MattersView {
        common: loaded.common,
        q,
        rows,
    })
}

#[component]
pub fn BillingMatters() -> Element {
    let view = use_server_future(get_billing_matters)?;
    let view = view.read();
    match &*view {
        Some(Ok(view)) => matters_body(view),
        _ => unavailable("Matters"),
    }
}

fn matters_body(view: &MattersView) -> Element {
    let today = view.common.today;
    let body = rsx! {
        div { class: "page-head", div { h1 { "Matters" } p { "Every open matter you work on. Open one to see its time, invoices and rates." } } }
        div { class: "card",
            div { class: "toolbar",
                form { class: "search", method: "get", action: MATTERS_PATH, role: "search",
                    span { dangerous_inner_html: SEARCH }
                    input { class: "field", name: "q", placeholder: "Search matters", value: "{view.q}", "aria-label": "Search matters" }
                }
            }
            table { class: "mtable",
                thead { tr {
                    th { "Matter" } th { class: "hide-sm", "Billing" }
                    th { class: "r", "Unbilled" } th { class: "r hide-sm", "Value" } th { class: "r hide-sm", "Billed" } th { class: "r hide-sm", "Next invoice" } th { class: "r hide-sm", "Last activity" }
                } }
                tbody {
                    if view.rows.is_empty() { tr { td { colspan: 7, class: "muted", "No matters match." } } }
                    for m in &view.rows {
                        tr { "data-href": "/app/projects/{m.code}/finances",
                            td { class: "mname", a { href: "/app/projects/{m.code}/finances", b { "{m.name}" } span { "{m.code}" } } }
                            td { class: "hide-sm", span { class: "tag", if m.legal_plan { "Legal plan" } else { "Hourly" } } }
                            td { class: "r num", b { "{hours(m.unbilled_minutes)} h" } }
                            td { class: "r num hide-sm", "{dollars(m.unbilled_cents)}" }
                            td { class: "r num hide-sm", "{dollars(m.billed_cents)}" }
                            td { class: "r hide-sm",
                                if let Some(c) = view.common.cycle(&m.code) {
                                    span { title: "{c.describe}", {c.invoice_on.format("%b %-d").to_string()} }
                                } else { "—" }
                            }
                            td { class: "r hide-sm muted", if let Some(d) = m.last { span { "data-day": "{d}", "{day_label(today, d)}" } } else { "—" } }
                        }
                    }
                }
            }
        }
    };
    frame(&view.common, "Matters", "Matters", MATTERS_PATH, body)
}

// ---------------------------------------------------------------- Invoices

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct InvoiceRow {
    reference: String,
    code: String,
    matter: String,
    issued: Option<chrono::NaiveDate>,
    due: Option<chrono::NaiveDate>,
    total_cents: i64,
    balance_cents: i64,
    /// `draft`, `sent`, `partial`, `paid`, `overdue`, `void` or `uncollectible`.
    status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DraftRow {
    code: String,
    matter: String,
    entries: usize,
    total_cents: i64,
    due: chrono::NaiveDate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PlanRow {
    code: String,
    matter: String,
    unbilled_minutes: i64,
    unbilled_cents: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InvoicesView {
    common: Common,
    tab: String,
    drafts: Vec<DraftRow>,
    sent: Vec<InvoiceRow>,
    plans: Vec<PlanRow>,
    collected_cents: i64,
}

#[server]
#[allow(
    clippy::too_many_lines,
    reason = "Drafts, sent invoices, payments and plan matters load together."
)]
pub async fn get_billing_invoices() -> Result<InvoicesView, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    use store::matter_invoices::Status;
    #[derive(Deserialize)]
    struct Query {
        tab: Option<String>,
    }
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Query>, _>().await?;
    let loaded = load().await?;
    let today = loaded.common.today;
    let ids: Vec<_> = loaded.projects.iter().map(|p| p.id).collect();
    let by_id: std::collections::HashMap<_, _> =
        loaded.projects.iter().map(|p| (p.id, p)).collect();
    let mut drafts = Vec::new();
    for p in &loaded.projects {
        if let Some(batch) = store::billing_batches::pending_for_project(&loaded.pg, p.id)
            .await
            .map_err(server_error)?
        {
            drafts.push(DraftRow {
                code: p.code.clone(),
                matter: p.name.clone(),
                entries: batch.entry_ids.len(),
                total_cents: batch.total_cents,
                due: batch.due_date,
            });
        }
    }
    let invoices = store::matter_invoices::for_projects(&loaded.db, &ids)
        .await
        .map_err(server_error)?;
    let month_start = chrono::Datelike::with_day(&today, 1).unwrap_or(today);
    let mut collected = 0;
    let mut sent = Vec::new();
    for invoice in &invoices {
        let Some(project) = by_id.get(&invoice.project_id) else {
            continue;
        };
        if matches!(invoice.status, Status::Pending | Status::Draft) {
            continue;
        }
        let balance = invoice.balance_due_cents();
        if invoice.amount_paid_cents > 0 {
            for payment in store::matter_invoices::payments(invoice.id)
                .await
                .map_err(server_error)?
            {
                if payment.received_on >= month_start {
                    collected += payment.amount_cents;
                }
            }
        }
        let status = match invoice.status {
            Status::Paid => "paid",
            Status::Void => "void",
            Status::Uncollectible => "uncollectible",
            _ if invoice.due_on.is_some_and(|d| d < today) && balance > 0 => "overdue",
            _ if invoice.amount_paid_cents > 0 && balance > 0 => "partial",
            _ => "sent",
        };
        sent.push(InvoiceRow {
            reference: invoice.reference.clone(),
            code: project.code.clone(),
            matter: project.name.clone(),
            issued: invoice.issued_on,
            due: invoice.due_on,
            total_cents: invoice.amount_cents,
            balance_cents: balance,
            status: status.into(),
        });
    }
    sent.sort_by(|a, b| {
        b.issued
            .cmp(&a.issued)
            .then_with(|| b.reference.cmp(&a.reference))
    });
    let all = entries(&loaded, today - chrono::Days::new(366 * 5)).await?;
    let plans = loaded
        .projects
        .iter()
        .filter(|p| p.legal_plan_id.is_some())
        .map(|p| {
            let es = all
                .iter()
                .filter(|e| e.project == p.id && e.unbilled && e.billable);
            PlanRow {
                code: p.code.clone(),
                matter: p.name.clone(),
                unbilled_minutes: es.clone().map(|e| e.minutes).sum(),
                unbilled_cents: es.map(|e| e.cents).sum(),
            }
        })
        .collect();
    Ok(InvoicesView {
        tab: query
            .tab
            .filter(|t| matches!(t.as_str(), "drafts" | "sent" | "claims"))
            .unwrap_or_else(|| "drafts".into()),
        common: loaded.common,
        drafts,
        sent,
        plans,
        collected_cents: collected,
    })
}

#[component]
pub fn BillingInvoices() -> Element {
    let view = use_server_future(get_billing_invoices)?;
    let view = view.read();
    match &*view {
        Some(Ok(view)) => invoices_body(view),
        _ => unavailable("Invoices"),
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        "paid" => "Paid",
        "partial" => "Part paid",
        "overdue" => "Overdue",
        "void" => "Void",
        "uncollectible" => "Uncollectible",
        _ => "Sent",
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "The page mirrors the prototype's stats, tabs and three tables."
)]
fn invoices_body(view: &InvoicesView) -> Element {
    let drafts_total: i64 = view.drafts.iter().map(|d| d.total_cents).sum();
    let open: Vec<_> = view
        .sent
        .iter()
        .filter(|i| i.balance_cents > 0 && !matches!(i.status.as_str(), "void" | "uncollectible"))
        .collect();
    let outstanding: i64 = open.iter().map(|i| i.balance_cents).sum();
    let overdue: Vec<_> = open.iter().filter(|i| i.status == "overdue").collect();
    let overdue_total: i64 = overdue.iter().map(|i| i.balance_cents).sum();
    let short = |d: Option<chrono::NaiveDate>| {
        d.map_or_else(|| "—".into(), |d| d.format("%b %-d").to_string())
    };
    let tab = view.tab.as_str();
    let tab_button = |key: &'static str, label: &'static str, n: usize| {
        rsx! { button { name: "tab", value: key, class: if tab == key { "on" } else { "" }, "{label} " span { class: "muted", "{n}" } } }
    };
    let body = rsx! {
        div { class: "page-head", div { h1 { "Invoices" } p { "Every matter’s invoices in one place. Entries lock when their invoice is sent. Each matter’s Finances tab generates, sends and records payments." } } }
        div { class: "stats",
            div { class: "card stat", div { class: "k", "Drafts" } div { class: "v", "{dollars(drafts_total)}" } div { class: "d", "{view.drafts.len()} awaiting review" } }
            div { class: "card stat", div { class: "k", "Outstanding" } div { class: "v", "{dollars(outstanding)}" } div { class: "d", "{open.len()} unpaid invoices" } }
            div { class: "card stat", div { class: "k", "Overdue" } div { class: "v", style: if overdue.is_empty() { "" } else { "color:var(--red)" }, "{dollars(overdue_total)}" } div { class: "d", "{overdue.len()} past due" } }
            div { class: "card stat", div { class: "k", "Collected this month" } div { class: "v", "{dollars(view.collected_cents)}" } div { class: "d", "Payments recorded on invoices" } }
        }
        form { class: "seg", style: "margin-bottom:14px", method: "get", action: INVOICES_PATH,
            {tab_button("drafts", "Drafts", view.drafts.len())}
            {tab_button("sent", "Sent & paid", view.sent.len())}
            {tab_button("claims", "Legal plan claims", view.plans.len())}
        }
        if tab == "sent" {
            div { class: "card", table { class: "mtable",
                thead { tr { th { "Invoice" } th { "Matter" } th { class: "hide-sm", "Issued" } th { class: "hide-sm", "Due" } th { class: "r", "Total" } th { class: "r hide-sm", "Balance" } th { class: "r", "Status" } } }
                tbody {
                    if view.sent.is_empty() { tr { td { colspan: 7, class: "muted", "No invoices sent yet." } } }
                    for i in &view.sent {
                        tr { "data-href": "/app/projects/{i.code}/invoices",
                            td { a { href: "/app/projects/{i.code}/invoices", b { "{i.reference}" } } }
                            td { class: "mname", b { style: "font-weight:500", "{i.matter}" } }
                            td { class: "hide-sm", "{short(i.issued)}" }
                            td { class: "hide-sm", "{short(i.due)}" }
                            td { class: "r num", "{dollars_cents(i.total_cents)}" }
                            td { class: "r num hide-sm", "{dollars_cents(i.balance_cents.max(0))}" }
                            td { class: "r", span { class: "pill inv-{i.status}", "{status_label(&i.status)}" } }
                        }
                    }
                }
            } }
        } else if tab == "claims" {
            div { class: "card",
                div { class: "card-head", h2 { "Ready to claim" } span { class: "sub", "legal plan matters collect time until the claim is filed" } }
                table { class: "mtable",
                    thead { tr { th { "Matter" } th { class: "r", "Unbilled" } th { class: "r hide-sm", "Value" } th { class: "r" } } }
                    tbody {
                        if view.plans.is_empty() { tr { td { colspan: 4, class: "muted", "No matter bills a legal plan." } } }
                        for p in &view.plans {
                            tr { "data-href": "/app/projects/{p.code}/finances",
                                td { class: "mname", a { href: "/app/projects/{p.code}/finances", b { "{p.matter}" } span { "{p.code}" } } }
                                td { class: "r num", b { "{hours(p.unbilled_minutes)} h" } }
                                td { class: "r num hide-sm", "{dollars(p.unbilled_cents)}" }
                                td { class: "r", a { class: "btn sm", href: "/app/projects/{p.code}/finances", "Open claims" } }
                            }
                        }
                    }
                }
            }
        } else if view.drafts.is_empty() {
            div { class: "card", div { class: "empty", style: "padding:56px 24px",
                b { "No drafts waiting" }
                div { style: "max-width:520px;margin:6px auto 0", "Generate an invoice from a matter’s Finances tab; its draft waits here for review until it is sent." }
            } }
        } else {
            div { class: "card",
                div { class: "card-head", h2 { "Drafts" } span { class: "sub", "waiting to be sent" } }
                table { class: "mtable",
                    thead { tr { th { "Matter" } th { class: "r hide-sm", "Entries" } th { class: "r hide-sm", "Due" } th { class: "r", "Total" } th { class: "r", "Status" } } }
                    tbody {
                        for d in &view.drafts {
                            tr { "data-href": "/app/projects/{d.code}/invoices",
                                td { class: "mname", a { href: "/app/projects/{d.code}/invoices", b { "{d.matter}" } span { "{d.code}" } } }
                                td { class: "r num hide-sm", "{d.entries}" }
                                td { class: "r hide-sm", {d.due.format("%b %-d").to_string()} }
                                td { class: "r num", b { "{dollars_cents(d.total_cents)}" } }
                                td { class: "r", span { class: "pill inv-draft", "Draft" } }
                            }
                        }
                    }
                }
            }
        }
    };
    frame(&view.common, "Invoices", "Invoices", INVOICES_PATH, body)
}

// ---------------------------------------------------------------- Reports

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Keeper {
    id: Uuid,
    name: String,
    billable_minutes: i64,
    other_minutes: i64,
    cents: i64,
    unbilled_cents: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ReportMatter {
    code: String,
    name: String,
    minutes: i64,
    cents: i64,
    /// Minutes by timekeeper, in the order of `keepers`.
    by: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReportsView {
    common: Common,
    which: String,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
    keepers: Vec<Keeper>,
    matters: Vec<ReportMatter>,
}

fn month(day: chrono::NaiveDate) -> (chrono::NaiveDate, chrono::NaiveDate) {
    use chrono::Datelike;
    let start = day.with_day(1).unwrap_or(day);
    let end = start
        .checked_add_months(chrono::Months::new(1))
        .and_then(|d| d.pred_opt())
        .unwrap_or(day);
    (start, end)
}

#[server]
pub async fn get_billing_reports() -> Result<ReportsView, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Query {
        which: Option<String>,
    }
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Query>, _>().await?;
    let loaded = load().await?;
    let today = loaded.common.today;
    let which = query
        .which
        .filter(|w| matches!(w.as_str(), "cur" | "prev" | "all"))
        .unwrap_or_else(|| "cur".into());
    let (start, end) = match which.as_str() {
        "prev" => month(month(today).0 - chrono::Days::new(1)),
        "all" => (today - chrono::Days::new(366 * 5), today),
        _ => month(today),
    };
    let ids: Vec<_> = loaded.projects.iter().map(|p| p.id).collect();
    let people = store::time_entries::project_timekeepers(&loaded.pg, &ids, loaded.common.actor)
        .await
        .map_err(server_error)?;
    let list: Vec<_> = entries(&loaded, start)
        .await?
        .into_iter()
        .filter(|e| (start..=end).contains(&e.day))
        .collect();
    let keepers: Vec<Keeper> = people
        .iter()
        .map(|(id, name)| {
            let es: Vec<_> = list.iter().filter(|e| e.attorney == *id).collect();
            Keeper {
                id: *id,
                name: name.clone(),
                billable_minutes: es.iter().filter(|e| e.billable).map(|e| e.minutes).sum(),
                other_minutes: es.iter().filter(|e| !e.billable).map(|e| e.minutes).sum(),
                cents: es.iter().map(|e| e.cents).sum(),
                unbilled_cents: es.iter().filter(|e| e.unbilled).map(|e| e.cents).sum(),
            }
        })
        .collect();
    let mut matters: Vec<ReportMatter> = loaded
        .projects
        .iter()
        .filter_map(|p| {
            let es: Vec<_> = list.iter().filter(|e| e.project == p.id).collect();
            (!es.is_empty()).then(|| ReportMatter {
                code: p.code.clone(),
                name: p.name.clone(),
                minutes: es.iter().map(|e| e.minutes).sum(),
                cents: es.iter().map(|e| e.cents).sum(),
                by: keepers
                    .iter()
                    .map(|k| {
                        es.iter()
                            .filter(|e| e.attorney == k.id)
                            .map(|e| e.minutes)
                            .sum()
                    })
                    .collect(),
            })
        })
        .collect();
    matters.sort_by(|a, b| {
        b.cents
            .cmp(&a.cents)
            .then_with(|| b.minutes.cmp(&a.minutes))
    });
    Ok(ReportsView {
        common: loaded.common,
        which,
        start,
        end,
        keepers,
        matters,
    })
}

#[component]
pub fn BillingReports() -> Element {
    let view = use_server_future(get_billing_reports)?;
    let view = view.read();
    match &*view {
        Some(Ok(view)) => reports_body(view),
        _ => unavailable("Reports"),
    }
}

/// The prototype's two series colours: navy (here teal) for the first attorney, bronze (here violet) for the next.
fn keeper_colour(i: usize) -> &'static str {
    if i.is_multiple_of(2) {
        "var(--navy)"
    } else {
        "var(--bronze)"
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "The page mirrors the prototype's two report cards."
)]
fn reports_body(view: &ReportsView) -> Element {
    let k = &view.keepers;
    let firm_billable: i64 = k.iter().map(|x| x.billable_minutes).sum();
    let firm_other: i64 = k.iter().map(|x| x.other_minutes).sum();
    let firm_cents: i64 = k.iter().map(|x| x.cents).sum();
    let firm_unbilled: i64 = k.iter().map(|x| x.unbilled_cents).sum();
    let max = view
        .matters
        .iter()
        .map(|m| m.minutes)
        .max()
        .unwrap_or(1)
        .max(1);
    let subtitle = if view.which == "all" {
        "All recorded time".to_owned()
    } else {
        format!(
            "{} – {}",
            view.start.format("%b %-d"),
            view.end.format("%b %-d")
        )
    };
    let body = rsx! {
        div { class: "page-head",
            div { h1 { "Reports" } p { "{subtitle}" } }
            div { class: "actions",
                form { class: "seg", method: "get", action: REPORTS_PATH,
                    for (v, label) in [("cur", "This period"), ("prev", "Last period"), ("all", "All time")] {
                        button { name: "which", value: v, class: if view.which == v { "on" } else { "" }, "{label}" }
                    }
                }
            }
        }
        div { class: "card", style: "margin-bottom:18px",
            div { class: "card-head", h2 { "Timekeepers" } }
            table { class: "mtable",
                thead { tr { th { "Attorney" } th { class: "r", "Billable h" } th { class: "r hide-sm", "Non-billable h" } th { class: "r", "Value" } th { class: "r hide-sm", "Unbilled" } } }
                tbody {
                    for x in k {
                        tr { style: "cursor:default",
                            td { span { style: "display:inline-flex;align-items:center;gap:10px",
                                span { class: "avatar sm", "{crate::redesign::initials(&x.name)}" }
                                b { style: "font-weight:600", "{x.name}" }
                            } }
                            td { class: "r num", "{hours(x.billable_minutes)}" }
                            td { class: "r num hide-sm", "{hours(x.other_minutes)}" }
                            td { class: "r num", b { "{dollars(x.cents)}" } }
                            td { class: "r num hide-sm", "{dollars(x.unbilled_cents)}" }
                        }
                    }
                    tr { style: "cursor:default;background:#fafbfc",
                        td { b { "Firm" } }
                        td { class: "r num", b { "{hours(firm_billable)}" } }
                        td { class: "r num hide-sm", "{hours(firm_other)}" }
                        td { class: "r num", b { "{dollars(firm_cents)}" } }
                        td { class: "r num hide-sm", "{dollars(firm_unbilled)}" }
                    }
                }
            }
        }
        div { class: "card",
            div { class: "card-head", h2 { "By matter" }
                div { class: "right legend",
                    for (i, x) in k.iter().enumerate() { span { i { style: "background:{keeper_colour(i)}" } "{x.name}" } }
                }
            }
            div { class: "card-body",
                if view.matters.is_empty() { div { class: "muted", "No time in this period." } }
                for m in &view.matters {
                    a { href: "/app/projects/{m.code}/finances", style: "display:block;padding:9px 0;border-bottom:1px solid var(--rule)",
                        div { style: "display:flex;gap:12px;justify-content:space-between",
                            span { style: "font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap", "{m.name}" }
                            span { class: "num", style: "white-space:nowrap", b { "{hours(m.minutes)} h" } span { class: "muted", " · {dollars(m.cents)}" } }
                        }
                        div { class: "hbar", style: "display:flex",
                            for (i, minutes) in m.by.iter().enumerate() {
                                i { style: "width:{minutes * 100 / max}%;border-radius:0;background:{keeper_colour(i)}" }
                            }
                        }
                    }
                }
            }
        }
    };
    frame(&view.common, "Reports", "Reports", REPORTS_PATH, body)
}

// ---------------------------------------------------------------- Settings

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RateRow {
    id: Uuid,
    name: String,
    default_cents: Option<i32>,
    since: Option<chrono::NaiveDate>,
    overrides: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsView {
    common: Common,
    rates: Vec<RateRow>,
    flash: Option<String>,
    error: Option<String>,
    /// Owners set any attorney's rates; everyone else sets their own.
    owner: bool,
}

#[server]
pub async fn get_billing_settings() -> Result<SettingsView, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Query {
        flash: Option<String>,
        error: Option<String>,
    }
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Query>, _>().await?;
    let loaded = load().await?;
    let today = loaded.common.today;
    let ids: Vec<_> = loaded.projects.iter().map(|p| p.id).collect();
    let people = store::attorney_rates::timekeepers(&loaded.pg, &ids)
        .await
        .map_err(server_error)?;
    let mut rates = Vec::new();
    for (id, name) in people {
        let history = store::attorney_rates::rates_for_person(&loaded.pg, id)
            .await
            .map_err(server_error)?;
        let current = history
            .iter()
            .find(|r| r.project_id.is_none() && r.effective_on <= today);
        rates.push(RateRow {
            id,
            name,
            default_cents: current.map(|r| r.hourly_rate_cents),
            since: current.map(|r| r.effective_on),
            overrides: history.iter().filter(|r| r.project_id.is_some()).count(),
        });
    }
    let owner = loaded.common.role == ViewerRole::Owner;
    Ok(SettingsView {
        common: loaded.common,
        rates,
        flash: query.flash,
        error: query.error,
        owner,
    })
}

#[component]
pub fn BillingSettings() -> Element {
    let view = use_server_future(get_billing_settings)?;
    let view = view.read();
    match &*view {
        Some(Ok(view)) => settings_body(view),
        _ => unavailable("Settings"),
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "The page mirrors the prototype's settings cards and both rate tables."
)]
fn settings_body(view: &SettingsView) -> Element {
    let (start, end) = month(view.common.today);
    let invoice_day = end.succ_opt().unwrap_or(end);
    let body = rsx! {
        div { class: "page-head", div { h1 { "Settings" } p { "Firm-wide billing settings. Both partners see the same values." } } }
        if let Some(error) = &view.error { div { class: "card", role: "alert", style: "margin-bottom:14px", div { class: "card-body", style: "color:var(--red)", "{error}" } } }
        if let Some(flash) = &view.flash { div { class: "card", role: "status", style: "margin-bottom:14px", div { class: "card-body", "{flash}" } } }
        div { class: "card", id: "billing-cycles", style: "margin-bottom:18px",
            div { class: "card-head", h2 { "Billing cycles" } span { class: "sub", "when each matter’s invoice is due" } }
            table { class: "mtable",
                thead { tr { th { "Matter" } th { "Cycle" } th { class: "hide-sm", "Current period" } th { class: "r", "Change" } } }
                tbody {
                    for m in &view.common.matters {
                        if let Some(c) = view.common.cycle(&m.code) {
                            tr { style: "cursor:default",
                                td { class: "mname", a { href: "/app/projects/{m.code}/finances", b { "{m.name}" } span { "{m.code}" } } }
                                td { "{c.describe}" if !c.own { span { class: "muted", " (default)" } } }
                                td { class: "hide-sm", {format!("{} – {} · invoice {}", c.start.format("%b %-d"), c.end.format("%b %-d"), c.invoice_on.format("%b %-d"))} }
                                td { class: "r",
                                    form { method: "post", action: SETTINGS_PATH, style: "display:inline-flex;gap:6px;align-items:center;justify-content:flex-end;flex-wrap:wrap",
                                        input { r#type: "hidden", name: "_csrf", value: "{view.common.csrf}" }
                                        input { r#type: "hidden", name: "scope", value: "cycle" }
                                        input { r#type: "hidden", name: "project", value: "{m.code}" }
                                        select { class: "field", style: "width:auto;height:32px", name: "cadence", "aria-label": "Cycle for {m.name}",
                                            option { value: "monthly", selected: c.cadence == "monthly", "Monthly" }
                                            option { value: "biweekly", selected: c.cadence == "biweekly", "Every two weeks" }
                                        }
                                        span { class: "muted", "from" }
                                        input { class: "field", style: "width:auto;height:32px", r#type: "date", name: "starts_on", value: (if c.own { c.starts_on } else { c.start }).to_string(), required: true, "aria-label": "Cycle starts on" }
                                        button { class: "btn sm", "Set" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        div { class: "split",
            div { class: "card", div { class: "card-head", h2 { "Default billing cycle" } }
                div { class: "card-body",
                    dl { class: "kv",
                        dt { "Default" } dd { "Monthly from the 1st" }
                        dt { "Current period" } dd { {format!("{} – {}", start.format("%b %-d"), end.format("%b %-d"))} }
                        dt { "Invoice date" } dd { {invoice_day.format("%A, %B %-d").to_string()} }
                    }
                    p { class: "help", style: "margin-top:10px", "A matter without a cycle of its own bills on this default. Set a matter’s own cycle, monthly or every two weeks from the day its engagement starts, under Billing cycles above: a matter that starts on the 3rd bills the 3rd to the 2nd." }
                    p { class: "help", style: "margin-top:14px", "Each attorney can edit their own entries on Time entries, and the firm’s admins can edit anyone’s at the firm, until they go on an invoice; then they are locked, and every edit stays in the entry’s history. Time increments are tenths of an hour (6 minutes), rounded up." }
                }
            }
            div { class: "card", div { class: "card-head", h2 { "Hourly rates" } span { class: "sub", "firm-wide defaults" } }
                div { class: "card-body",
                    for r in &view.rates {
                        // One block per attorney, all alike: the name and current rate, and beneath it the same form,
                        // at the same indent, wherever this person may set that rate.
                        div { style: "border-bottom:1px solid var(--rule);padding:10px 0",
                            div { class: "tk-row", style: "border-bottom:0;padding:0",
                                span { class: "avatar", "{crate::redesign::initials(&r.name)}" }
                                span { class: "nm", "{r.name}" if r.id == view.common.actor { span { class: "muted", " (you)" } } }
                                span { class: "vals",
                                    b { class: "num", if let Some(c) = r.default_cents { "{dollars(i64::from(c))} / hr" } else { "No default rate" } }
                                    span {
                                        if let Some(d) = r.since { {format!("since {}", d.format("%b %-d, %Y"))} }
                                        if r.overrides > 0 { {format!(" · {} matter rate{}", r.overrides, if r.overrides == 1 { "" } else { "s" })} }
                                    }
                                }
                            }
                            if view.owner || r.id == view.common.actor {
                                form { class: "rate-form", method: "post", action: SETTINGS_PATH,
                                    input { r#type: "hidden", name: "_csrf", value: "{view.common.csrf}" }
                                    input { r#type: "hidden", name: "scope", value: "default" }
                                    input { r#type: "hidden", name: "person", value: "{r.id}" }
                                    span { class: "muted", "$" }
                                    input { class: "field num", name: "hourly_rate", inputmode: "decimal", required: true, placeholder: "0.00", "aria-label": "Default hourly rate for {r.name}" }
                                    span { class: "muted", "/ hr from" }
                                    input { class: "field", r#type: "date", name: "effective_on", value: "{view.common.today}", required: true, "aria-label": "Takes effect on" }
                                    button { class: "btn sm", "Set" }
                                }
                            }
                        }
                    }
                    p { class: "help", "A new rate applies to entries dated from its effective date; saved entries keep the rate they were made at. A matter’s own rate, below, comes before the default, and a rate typed on a single entry comes before both." }
                    if view.owner { p { class: "help", "As an Owner you can set every attorney’s rates; each attorney can set their own." } }
                }
            }
        }
        div { class: "card", style: "margin-top:18px",
            div { class: "card-head", h2 { "Matter rates" } span { class: "sub", "your rate on each matter today" } }
            table { class: "mtable",
                thead { tr { th { "Matter" } th { class: "r", "Your rate" } th { class: "r", "New rate" } } }
                tbody {
                    for m in &view.common.matters {
                        tr { style: "cursor:default",
                            td { class: "mname", a { href: "/app/projects/{m.code}/finances", b { "{m.name}" } span { "{m.code}" } } }
                            td { class: "r num", if let Some(c) = m.rate_cents { "{dollars(i64::from(c))} / hr" } else { span { class: "muted", "No rate" } } }
                            td { class: "r",
                                form { method: "post", action: SETTINGS_PATH, style: "display:inline-flex;gap:6px;align-items:center;justify-content:flex-end;flex-wrap:wrap",
                                    input { r#type: "hidden", name: "_csrf", value: "{view.common.csrf}" }
                                    input { r#type: "hidden", name: "scope", value: "matter" }
                                    input { r#type: "hidden", name: "project", value: "{m.code}" }
                                    if view.owner {
                                        select { class: "field", style: "width:auto;height:32px", name: "person", "aria-label": "Whose rate on {m.name}",
                                            for r in &view.rates {
                                                option { value: "{r.id}", selected: r.id == view.common.actor, "{r.name}" }
                                            }
                                        }
                                    }
                                    span { class: "muted", "$" }
                                    input { class: "field num", style: "width:90px;height:32px;text-align:right", name: "hourly_rate", inputmode: "decimal", required: true, "aria-label": "New hourly rate for {m.name}" }
                                    input { class: "field", style: "width:auto;height:32px", r#type: "date", name: "effective_on", value: "{view.common.today}", required: true, "aria-label": "Takes effect on" }
                                    button { class: "btn sm", "Set" }
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    frame(&view.common, "Settings", "Settings", SETTINGS_PATH, body)
}

const SEARCH: &str = r#"<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn common() -> Common {
        Common {
            role: ViewerRole::Lawyer,
            today: chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
            actor: Uuid::nil(),
            person: None,
            timer: None,
            csrf: "t".into(),
            row_ids: vec![Uuid::nil(); 11],
            matters: Vec::new(),
            cycles: Vec::new(),
        }
    }

    #[test]
    fn expenses_list_each_cost_with_its_receipt_and_say_what_was_saved() {
        let mut c = common();
        c.matters = vec![EntryMatter {
            code: "sample".into(),
            name: "Sample matter".into(),
            rate_cents: None,
        }];
        let receipt = Uuid::now_v7();
        let html = dioxus_ssr::render_element(expenses_body(&ExpensesView {
            common: c,
            key: Uuid::nil(),
            show: "unbilled".into(),
            flash: Some("Saved the expense".into()),
            error: Some("Attach the receipt.".into()),
            rows: vec![ExpenseLine {
                code: "sample".into(),
                matter: "Sample matter".into(),
                day: chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
                payee: "Clark County Clerk".into(),
                description: "Filing fee".into(),
                category: "Court filing fee".into(),
                cents: 27_000,
                billing: "unbilled".into(),
                receipt: Some(receipt),
            }],
        }));
        assert!(
            html.contains("role=\"status\"") && html.contains("Saved the expense"),
            "{html}"
        );
        assert!(
            html.contains("role=\"alert\"") && html.contains("Attach the receipt."),
            "{html}"
        );
        assert!(html.contains("$270.00"));
        assert!(html.contains(&format!("/app/projects/sample/documents/{receipt}")));
        assert!(html.contains("id=\"expense-new\""));
        assert!(
            html.contains("<td class=\"nowrap\">Dec 2, 2026</td>"),
            "{html}"
        );
    }

    #[test]
    fn matters_list_unbilled_time_and_link_each_matters_finances() {
        let html = dioxus_ssr::render_element(matters_body(&MattersView {
            common: common(),
            q: String::new(),
            rows: vec![MatterRow {
                code: "sample".into(),
                name: "Sample matter".into(),
                legal_plan: true,
                unbilled_minutes: 72,
                unbilled_cents: 39_000,
                billed_cents: 100_000,
                all_minutes: 600,
                last: Some(chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap()),
            }],
        }));
        for text in [
            "1.2 h",
            "$390",
            "$1,000",
            "Legal plan",
            "Today",
            "/app/projects/sample/finances",
        ] {
            assert!(html.contains(text), "{text}");
        }
    }

    #[test]
    fn invoices_total_outstanding_and_overdue_balances() {
        let row = |status: &str, balance: i64| InvoiceRow {
            reference: "INV-1".into(),
            code: "sample".into(),
            matter: "Sample".into(),
            issued: None,
            due: None,
            total_cents: 50_000,
            balance_cents: balance,
            status: status.into(),
        };
        let html = dioxus_ssr::render_element(invoices_body(&InvoicesView {
            common: common(),
            tab: "sent".into(),
            drafts: Vec::new(),
            sent: vec![row("overdue", 20_000), row("sent", 30_000), row("paid", 0)],
            plans: Vec::new(),
            collected_cents: 12_500,
        }));
        for text in [
            "$500",
            "$200",
            "2 unpaid invoices",
            "1 past due",
            "$125",
            "pill inv-overdue",
            "Part paid",
        ] {
            if text == "Part paid" {
                assert!(!html.contains(text));
            } else {
                assert!(html.contains(text), "{text}");
            }
        }
    }

    #[test]
    fn reports_total_the_firm_row() {
        let keeper = |name: &str, b, c| Keeper {
            id: Uuid::new_v4(),
            name: name.into(),
            billable_minutes: b,
            other_minutes: 6,
            cents: c,
            unbilled_cents: c / 2,
        };
        let html = dioxus_ssr::render_element(reports_body(&ReportsView {
            common: common(),
            which: "cur".into(),
            start: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            end: chrono::NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            keepers: vec![
                keeper("Waleed Amer", 60, 30_000),
                keeper("Nicholas Shook", 120, 60_000),
            ],
            matters: Vec::new(),
        }));
        assert!(html.contains("3.0") && html.contains("$900") && html.contains("Dec 1 – Dec 31"));
    }

    #[test]
    fn only_an_owner_gets_rate_forms_for_other_attorneys() {
        let other = Uuid::from_u128(7);
        let rate = |id, name: &str| RateRow {
            id,
            name: name.into(),
            default_cents: Some(32_500),
            since: None,
            overrides: 0,
        };
        let mut c = common();
        c.matters = vec![EntryMatter {
            code: "sample".into(),
            name: "Sample".into(),
            rate_cents: None,
        }];
        let mut view = SettingsView {
            common: c,
            rates: vec![
                rate(Uuid::nil(), "Olive Owner"),
                rate(other, "Nicholas Shook"),
            ],
            flash: None,
            error: None,
            owner: true,
        };
        let html = dioxus_ssr::render_element(settings_body(&view));
        assert!(
            html.contains(&format!("value=\"{other}\"")),
            "an owner can pick another attorney"
        );
        assert!(html.contains("Default hourly rate for Nicholas Shook"));
        assert!(
            html.contains("Default hourly rate for Olive Owner"),
            "the owner sets their own in the same layout"
        );
        view.owner = false;
        let html = dioxus_ssr::render_element(settings_body(&view));
        assert!(!html.contains(&format!("value=\"{other}\"")));
        assert!(!html.contains("Default hourly rate for Nicholas Shook"));
        assert!(html.contains("Default hourly rate for Olive Owner"));
    }
}
