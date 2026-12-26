//! Billing's Matters, Invoices, Reports and Settings pages in the redesign, after the billing prototype
//! (`mattersView`, `invoicesView`, `reportsView` and `settingsView` in `guieb-shook/billing/v1/app.js`).
//!
//! Each page reads Navigator's own records for the matters the person may see: Time Entries, Matter Invoices,
//! pending Matter Billing Batches, and Attorney Rates. Actions on one matter (generating or sending an invoice,
//! recording a payment, filing a legal plan claim, setting a rate) stay on that matter's Finances tab, which every
//! row links to.
use crate::components::{PaidInto, PaidIntoChip};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::billing_entry::{day_label, dollars, dollars_cents, hours, EntryForm, EntryMatter};
use crate::people::ViewerRole;

pub const MATTERS_PATH: &str = "/app/portal/matters";
pub const INVOICES_PATH: &str = "/app/portal/invoices";
pub const REPORTS_PATH: &str = "/app/portal/reports";
pub const SETTINGS_PATH: &str = "/app/portal/settings";
pub const RATES_PATH: &str = "/app/portal/rates";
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
    let mut projects = store::access::billing_projects_for_lawyer(
        &db,
        Some(actor),
        crate::lawyer_dashboard::store_role(role),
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
    let principal_of = crate::billing_entry::principal_firms(Some(actor)).await;
    let active = store::projects::active_project_ids(&projects)
        .await
        .map_err(server_error)?;
    let matters = projects
        .iter()
        .filter(|p| active.contains(&p.id))
        .map(|p| EntryMatter {
            code: p.code.clone(),
            name: p.name.clone(),
            rate_cents: rates.get(&p.id).copied(),
            priceable: p.firm_id.is_some_and(|firm| principal_of.contains(&firm)),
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
        document::Stylesheet { href: crate::billing_entry::STYLESHEET_HREF }
        document::Script { src: crate::billing_entry::SCRIPT_SRC, defer: true }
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
        receipt: None,
        pending: Vec::new(),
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
                        tr { "data-href": "/app/projects/{r.code}/billing",
                            "data-facts": crate::item_drawer::facts("Expense", &r.description, &[
                                ("Date paid", &r.day.format("%B %-d, %Y").to_string()),
                                ("Amount", &dollars_cents(r.cents)),
                                ("Paid to", &r.payee),
                                ("Category", &r.category),
                                ("Status", expense_status(&r.billing).1),
                                ("Matter", &r.matter),
                            ], "Open matter billing"),
                            td { class: "nowrap", "{r.day.format(\"%b %-d, %Y\")}" }
                            td { class: "mname", a { href: "/app/projects/{r.code}/billing", b { "{r.matter}" } span { "{r.code}" } } }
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
                        tr { "data-href": "/app/projects/{m.code}/billing",
                            td { class: "mname", a { href: "/app/projects/{m.code}/billing", b { "{m.name}" } span { "{m.code}" } } }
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
    paid_into: Option<PaidInto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DraftRow {
    code: String,
    matter: String,
    entries: usize,
    total_cents: i64,
    due: chrono::NaiveDate,
    paid_into: PaidInto,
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
                paid_into: if batch.stripe_iolta {
                    PaidInto::trust(batch.trust_state.as_deref())
                } else {
                    PaidInto::Operating
                },
            });
        }
    }
    let invoices = store::matter_invoices::for_projects(&loaded.db, &ids)
        .await
        .map_err(server_error)?;
    let month_start = chrono::Datelike::with_day(&today, 1).unwrap_or(today);
    let mut collected = 0;
    let mut sent = Vec::new();
    let mut routes = std::collections::HashMap::new();
    for invoice in &invoices {
        let project = by_id[&invoice.project_id];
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
            // A chargeback holds the invoice while Stripe adjudicates it.
            Status::Disputed => "disputed",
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
            paid_into: crate::project_billing::paid_into(
                invoice,
                routes
                    .entry(project.firm_id)
                    .or_insert_with(|| crate::project_billing::trust_routes(project.firm_id)),
            ),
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
        "disputed" => "Disputed",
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
    let mut accounts = std::collections::BTreeMap::new();
    for invoice in &open {
        if let Some(account) = &invoice.paid_into {
            let (cents, count) = accounts.entry(account).or_insert((0i64, 0usize));
            *cents += invoice.balance_cents;
            *count += 1;
        }
    }
    let overdue_total: i64 = overdue.iter().map(|i| i.balance_cents).sum();
    let short = |d: Option<chrono::NaiveDate>| {
        d.map_or_else(|| "—".into(), |d| d.format("%b %-d").to_string())
    };
    let tab = view.tab.as_str();
    let tab_button = |key: &'static str, label: &'static str, n: usize| {
        rsx! { button { name: "tab", value: key, class: if tab == key { "on" } else { "" }, "{label} " span { class: "muted", "{n}" } } }
    };
    let body = rsx! {
        div { class: "page-head", div { h1 { "Invoices" } p { "Every matter’s invoices in one place. Entries lock when their invoice is sent. Each matter’s " a { href: "/app/projects", "Billing tab" } " generates, sends and records payments." } } }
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
            if !accounts.is_empty() {
                section { class: "paid-into-accounts", "aria-label": "Outstanding by account",
                    for (account, (cents, count)) in accounts {
                        div { class: "card stat",
                            div { PaidIntoChip { account: account.clone() } }
                            div { class: "v", "{dollars(cents)}" }
                            div { class: "d", {format!("outstanding on {count} invoice{}", if count == 1 { "" } else { "s" })} }
                        }
                    }
                }
            }
            div { class: "card", table { class: "mtable",
                thead { tr { th { "Invoice" } th { "Matter" } th { "Paid into" } th { class: "hide-sm", "Issued" } th { class: "hide-sm", "Due" } th { class: "r", "Total" } th { class: "r hide-sm", "Balance" } th { class: "r", "Status" } } }
                tbody {
                    if view.sent.is_empty() { tr { td { colspan: 8, class: "muted", "No invoices sent yet." } } }
                    for i in &view.sent {
                        tr { "data-href": "/app/projects/{i.code}/invoices",
                            "data-facts": crate::item_drawer::facts("Invoice", &i.reference, &[
                                ("Matter", &i.matter),
                                ("Paid into", &i.paid_into.as_ref().map_or_else(|| "Outside Stripe".to_owned(), PaidInto::name)),
                                ("Issued", &short(i.issued)),
                                ("Due", &short(i.due)),
                                ("Total", &dollars_cents(i.total_cents)),
                                ("Balance", &dollars_cents(i.balance_cents.max(0))),
                                ("Status", status_label(&i.status)),
                            ], "Open matter invoices"),
                            td { a { href: "/app/projects/{i.code}/invoices", b { "{i.reference}" } } }
                            td { class: "mname", b { style: "font-weight:500", "{i.matter}" } }
                            td { if let Some(account) = i.paid_into.clone() { PaidIntoChip { account } } else { "—" } }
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
                            tr { "data-href": "/app/projects/{p.code}/billing",
                                td { class: "mname", a { href: "/app/projects/{p.code}/billing", b { "{p.matter}" } span { "{p.code}" } } }
                                td { class: "r num", b { "{hours(p.unbilled_minutes)} h" } }
                                td { class: "r num hide-sm", "{dollars(p.unbilled_cents)}" }
                                td { class: "r", a { class: "btn sm", href: "/app/projects/{p.code}/billing", "Open claims" } }
                            }
                        }
                    }
                }
            }
        } else if view.drafts.is_empty() {
            div { class: "card", div { class: "empty", style: "padding:56px 24px",
                b { "No drafts waiting" }
                div { style: "max-width:520px;margin:6px auto 0", "Generate an invoice from a matter’s Billing tab; its draft waits here for review until it is sent." }
            } }
        } else {
            div { class: "card",
                div { class: "card-head", h2 { "Drafts" } span { class: "sub", "waiting to be sent" } }
                table { class: "mtable",
                    thead { tr { th { "Matter" } th { "Paid into" } th { class: "r hide-sm", "Entries" } th { class: "r hide-sm", "Due" } th { class: "r", "Total" } th { class: "r", "Status" } } }
                    tbody {
                        for d in &view.drafts {
                            tr { "data-href": "/app/projects/{d.code}/invoices",
                                "data-facts": crate::item_drawer::facts("Draft invoice", &d.matter, &[
                                    ("Paid into", &d.paid_into.name()),
                                    ("Entries", &d.entries.to_string()),
                                    ("Due", &d.due.format("%B %-d, %Y").to_string()),
                                    ("Total", &dollars_cents(d.total_cents)),
                                ], "Review and send"),
                                td { class: "mname", a { href: "/app/projects/{d.code}/invoices", b { "{d.matter}" } span { "{d.code}" } } }
                                td { PaidIntoChip { account: d.paid_into.clone() } }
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
    matters.sort_by_key(|matter| std::cmp::Reverse((matter.cents, matter.minutes)));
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
                    a { href: "/app/projects/{m.code}/billing", style: "display:block;padding:9px 0;border-bottom:1px solid var(--rule)",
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsView {
    common: Common,
    flash: Option<String>,
    error: Option<String>,
}

#[server]
pub async fn get_billing_settings() -> Result<SettingsView, ServerFnError> {
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Query {
        flash: Option<String>,
        error: Option<String>,
    }
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Query>, _>().await?;
    let loaded = load().await?;
    Ok(SettingsView {
        common: loaded.common,
        flash: query.flash,
        error: query.error,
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
    reason = "The page mirrors the prototype's settings cards."
)]
fn settings_body(view: &SettingsView) -> Element {
    let (start, end) = month(view.common.today);
    let invoice_day = end.succ_opt().unwrap_or(end);
    let body = rsx! {
        div { class: "page-head", div { h1 { "Settings" } p { "Each matter’s billing cycle and the firm’s time rules. Rates have their own page." } } }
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
                                td { class: "mname", a { href: "/app/projects/{m.code}/billing", b { "{m.name}" } span { "{m.code}" } } }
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
            div { class: "card", div { class: "card-head", h2 { "Rates" } }
                div { class: "card-body",
                    p { "Default hourly rates, their history and each person’s rate on particular matters are on the Rates page. Only the firm’s principals set or change them." }
                    a { class: "btn sm", href: RATES_PATH, style: "margin-top:10px", "Open Rates" }
                }
            }
        }
    };
    frame(&view.common, "Settings", "Settings", SETTINGS_PATH, body)
}

// ---------------------------------------------------------------- Rates

/// One rate in a person's history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RateLine {
    /// "Default" or the matter's name.
    scope: String,
    cents: i32,
    since: chrono::NaiveDate,
    /// In effect today (the newest that has started, per scope).
    current: bool,
}

/// One of a firm's people and their rates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RatePersonRow {
    id: Uuid,
    name: String,
    /// What they do at the firm, in the firm's words: Attorney, Clerk, or on its matters without a membership.
    role: String,
    member: bool,
    principal: bool,
    default_cents: Option<i32>,
    since: Option<chrono::NaiveDate>,
    history: Vec<RateLine>,
}

/// One firm's Rates card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FirmRates {
    id: Uuid,
    name: String,
    /// The signed-in person is one of its principals, so the card shows the forms.
    principal: bool,
    principals: Vec<String>,
    people: Vec<RatePersonRow>,
    /// The firm's matters the signed-in person bills, for a matter rate: (code, name).
    matters: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RatesView {
    common: Common,
    firms: Vec<FirmRates>,
    flash: Option<String>,
    error: Option<String>,
}

#[cfg(feature = "server")]
fn role_label(membership: Option<&str>) -> String {
    match membership {
        Some("admin" | "lawyer") => "Attorney",
        Some("clerk") => "Clerk",
        _ => "On the firm’s matters",
    }
    .into()
}

/// One person's row on Rates: their default rate in effect today, and every default and matter rate they have had.
#[cfg(feature = "server")]
async fn rate_person_row(
    loaded: &Loaded,
    person: &store::firm_principals::RatePerson,
    names: &mut std::collections::HashMap<Uuid, String>,
) -> Result<RatePersonRow, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let today = loaded.common.today;
    let history = store::attorney_rates::rates_for_person(&loaded.pg, person.id)
        .await
        .map_err(server_error)?;
    let mut seen = std::collections::HashSet::new();
    let mut lines = Vec::new();
    for rate in &history {
        let scope = match rate.project_id {
            None => "Default".to_string(),
            Some(project_id) => {
                if let Some(name) = names.get(&project_id) {
                    name.clone()
                } else {
                    let name = store::projects::find_by_id(&loaded.db, project_id)
                        .await
                        .map_err(server_error)?
                        .map_or_else(|| "A matter".to_string(), |p| p.name);
                    names.insert(project_id, name.clone());
                    name
                }
            }
        };
        // History is newest first, so the first started rate in each scope is the one in effect.
        let current = rate.effective_on <= today && seen.insert(rate.project_id);
        lines.push(RateLine {
            scope,
            cents: rate.hourly_rate_cents,
            since: rate.effective_on,
            current,
        });
    }
    let default = history
        .iter()
        .find(|r| r.project_id.is_none() && r.effective_on <= today);
    Ok(RatePersonRow {
        id: person.id,
        name: person.name.clone(),
        role: role_label(person.membership.as_deref()),
        member: person.membership.is_some(),
        principal: person.principal,
        default_cents: default.map(|r| r.hourly_rate_cents),
        since: default.map(|r| r.effective_on),
        history: lines,
    })
}

/// Rates: every billable person at each of the signed-in person's firms, with their default rate, its history and their
/// matter rates. Only a firm's principals set or change them (Waleed, 2026-12-05).
#[server]
pub async fn get_billing_rates() -> Result<RatesView, ServerFnError> {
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
    let actor = loaded.common.actor;
    let mut firm_ids: Vec<Uuid> = store::firms::memberships_for_person(&loaded.db, actor)
        .await
        .map_err(server_error)?
        .into_iter()
        .map(|m| m.firm_id)
        .collect();
    if firm_ids.is_empty() && loaded.common.role == ViewerRole::Owner {
        firm_ids = store::firms::all(&loaded.db)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|f| f.id)
            .collect();
    }
    let principal_of = store::firm_principals::principal_firm_ids(actor)
        .await
        .map_err(server_error)?;
    let mut names: std::collections::HashMap<Uuid, String> = std::collections::HashMap::new();
    let mut firms = Vec::new();
    for firm_id in firm_ids {
        let Some(firm) = store::firms::find_by_id(&loaded.db, firm_id)
            .await
            .map_err(server_error)?
        else {
            continue;
        };
        let people = store::firm_principals::rate_people(firm_id)
            .await
            .map_err(server_error)?;
        let mut rows = Vec::new();
        for person in &people {
            rows.push(rate_person_row(&loaded, person, &mut names).await?);
        }
        firms.push(FirmRates {
            id: firm_id,
            name: firm.name,
            principal: principal_of.contains(&firm_id),
            principals: people
                .iter()
                .filter(|p| p.principal)
                .map(|p| p.name.clone())
                .collect(),
            people: rows,
            matters: loaded
                .projects
                .iter()
                .filter(|p| {
                    p.firm_id == Some(firm_id)
                        && loaded
                            .common
                            .matters
                            .iter()
                            .any(|matter| matter.code == p.code)
                })
                .map(|p| (p.code.clone(), p.name.clone()))
                .collect(),
        });
    }
    firms.sort_by(|a, b| b.principal.cmp(&a.principal).then(a.name.cmp(&b.name)));
    Ok(RatesView {
        common: loaded.common,
        firms,
        flash: query.flash,
        error: query.error,
    })
}

#[component]
pub fn BillingRates() -> Element {
    let view = use_server_future(get_billing_rates)?;
    let view = view.read();
    match &*view {
        Some(Ok(view)) => rates_body(view),
        _ => unavailable("Rates"),
    }
}

fn rate_text(cents: Option<i32>) -> String {
    cents.map_or_else(
        || "No default rate".into(),
        |c| format!("{} / hr", dollars(i64::from(c))),
    )
}

fn names_list(names: &[String]) -> String {
    match names {
        [] => "no one yet".into(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "One card per firm: its people, their rates and history, and the principals' forms."
)]
fn rates_body(view: &RatesView) -> Element {
    let csrf = view.common.csrf.clone();
    let today = view.common.today;
    let body = rsx! {
        div { class: "page-head", div { h1 { "Rates" } p { "Every billable person at the firm: their default hourly rate, its history, and their rate on particular matters. Only the firm’s principals set or change rates." } } }
        if let Some(error) = &view.error { div { class: "card", role: "alert", style: "margin-bottom:14px", div { class: "card-body", style: "color:var(--red)", "{error}" } } }
        if let Some(flash) = &view.flash { div { class: "card", role: "status", style: "margin-bottom:14px", div { class: "card-body", "{flash}" } } }
        if view.firms.is_empty() { div { class: "card", div { class: "card-body muted", "You are not a member of a firm, so there are no rates to show." } } }
        for firm in &view.firms {
            div { class: "card", style: "margin-bottom:18px", id: "firm-{firm.id}",
                div { class: "card-head", h2 { "{firm.name}" } span { class: "sub", "Set by the firm’s principals: {names_list(&firm.principals)}" } }
                table { class: "mtable rates-table",
                    thead { tr { th { "Person" } th { class: "hide-sm", "Role" } th { "Default rate" } th { class: "hide-sm", "Matter rates" } } }
                    tbody {
                        for person in &firm.people {
                            tr { style: "cursor:default",
                                td {
                                    span { style: "display:inline-flex;align-items:center;gap:10px",
                                        span { class: "avatar sm", "{crate::redesign::initials(&person.name)}" }
                                        b { style: "font-weight:600", "{person.name}" }
                                        if person.id == view.common.actor { span { class: "muted", "(you)" } }
                                        if person.principal { span { class: "tag grey", "Principal" } }
                                    }
                                    if !person.history.is_empty() {
                                        details { class: "rate-history",
                                            summary { "History" }
                                            ul {
                                                for line in &person.history {
                                                    li { class: if line.current { "" } else { "muted" },
                                                        {format!("{} · {} / hr from {}", line.scope, dollars(i64::from(line.cents)), line.since.format("%b %-d, %Y"))}
                                                        if line.current { " · in effect" }
                                                        if line.since > today { " · upcoming" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if firm.principal {
                                        form { class: "rate-form", method: "post", action: RATES_PATH,
                                            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                            input { r#type: "hidden", name: "firm", value: "{firm.id}" }
                                            input { r#type: "hidden", name: "action", value: "default" }
                                            input { r#type: "hidden", name: "person", value: "{person.id}" }
                                            span { class: "muted", "$" }
                                            input { class: "field num", name: "hourly_rate", inputmode: "decimal", required: true, placeholder: "0.00", "aria-label": "Default hourly rate for {person.name}" }
                                            span { class: "muted", "/ hr from" }
                                            input { class: "field", r#type: "date", name: "effective_on", value: "{today}", required: true, "aria-label": "Takes effect on" }
                                            button { class: "btn sm", "Set" }
                                        }
                                    }
                                }
                                td { class: "hide-sm", "{person.role}" }
                                td { b { class: "num", "{rate_text(person.default_cents)}" }
                                    if let Some(since) = person.since { div { class: "muted small", {format!("since {}", since.format("%b %-d, %Y"))} } }
                                }
                                td { class: "hide-sm small",
                                    for line in person.history.iter().filter(|l| l.current && l.scope != "Default") {
                                        div { {format!("{}: {} / hr", line.scope, dollars(i64::from(line.cents)))} }
                                    }
                                }
                            }
                        }
                    }
                }
                if firm.principal {
                    div { class: "card-body", style: "border-top:1px solid var(--rule)",
                        h3 { class: "lbl", "Rate on one matter" }
                        p { class: "help", "A matter’s own rate comes before the person’s default on that matter. Entries keep the rate they were saved at." }
                        form { class: "rate-form", method: "post", action: RATES_PATH, style: "flex-wrap:wrap",
                            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                            input { r#type: "hidden", name: "firm", value: "{firm.id}" }
                            input { r#type: "hidden", name: "action", value: "matter" }
                            select { class: "field", style: "width:auto", name: "person", required: true, "aria-label": "Whose rate",
                                option { value: "", "Choose a person" }
                                for person in &firm.people { option { value: "{person.id}", "{person.name}" } }
                            }
                            select { class: "field", style: "width:auto", name: "project", required: true, "aria-label": "On which matter",
                                option { value: "", "Choose a matter" }
                                for (code, name) in &firm.matters { option { value: "{code}", "{name}" } }
                            }
                            span { class: "muted", "$" }
                            input { class: "field num", name: "hourly_rate", inputmode: "decimal", required: true, placeholder: "0.00", "aria-label": "Hourly rate on the matter" }
                            span { class: "muted", "/ hr from" }
                            input { class: "field", r#type: "date", name: "effective_on", value: "{today}", required: true, "aria-label": "Takes effect on" }
                            button { class: "btn sm", "Set" }
                        }
                        h3 { class: "lbl", style: "margin-top:16px", "Principals" }
                        p { class: "help", "The firm’s owners or managing members. Only they set or change rates, a rate typed on one entry included. The firm keeps at least one." }
                        div { style: "display:flex;flex-wrap:wrap;gap:8px",
                            for person in firm.people.iter().filter(|p| p.member) {
                                form { method: "post", action: RATES_PATH,
                                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                    input { r#type: "hidden", name: "firm", value: "{firm.id}" }
                                    input { r#type: "hidden", name: "person", value: "{person.id}" }
                                    input { r#type: "hidden", name: "action", value: if person.principal { "principal_remove" } else { "principal_add" } }
                                    button { class: if person.principal { "btn sm" } else { "btn sm ghost" }, r#type: "submit",
                                        "aria-pressed": if person.principal { "true" } else { "false" },
                                        if person.principal { "Remove {person.name}" } else { "Add {person.name}" }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    div { class: "card-body help", style: "border-top:1px solid var(--rule)", "Only the firm’s principals set or change rates. Ask {names_list(&firm.principals)} to change one." }
                }
            }
        }
    };
    frame(&view.common, "Rates", "Rates", RATES_PATH, body)
}

const SEARCH: &str = r#"<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "server")]
    #[test]
    fn a_firm_membership_reads_as_the_role_the_rates_page_shows() {
        assert_eq!(role_label(Some("lawyer")), "Attorney");
        assert_eq!(role_label(Some("clerk")), "Clerk");
        assert_eq!(role_label(None), "On the firm’s matters");
    }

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
            priceable: false,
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
            "/app/projects/sample/billing",
        ] {
            assert!(html.contains(text), "{text}");
        }
    }

    #[test]
    fn invoices_total_outstanding_and_overdue_balances() {
        let row = |status: &str, balance: i64, paid_into| InvoiceRow {
            paid_into: Some(paid_into),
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
            sent: vec![
                row("overdue", 20_000, PaidInto::trust(Some("CA"))),
                row("sent", 30_000, PaidInto::Operating),
                row("paid", 0, PaidInto::trust(Some("WA"))),
            ],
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
            "California IOLTA",
            "outstanding on 1 invoice",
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

    fn firm(principal: bool) -> FirmRates {
        let person = |n: u128, name: &str, principal: bool, member: bool| RatePersonRow {
            id: Uuid::from_u128(n),
            name: name.into(),
            role: if member {
                "Attorney"
            } else {
                "On the firm’s matters"
            }
            .into(),
            member,
            principal,
            default_cents: Some(32_500),
            since: chrono::NaiveDate::from_ymd_opt(2026, 1, 1),
            history: vec![
                RateLine {
                    scope: "Default".into(),
                    cents: 32_500,
                    since: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    current: true,
                },
                RateLine {
                    scope: "Sample matter".into(),
                    cents: 40_000,
                    since: chrono::NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
                    current: true,
                },
            ],
        };
        FirmRates {
            id: Uuid::from_u128(1),
            name: "Example Law Firm".into(),
            principal,
            principals: vec!["Firm Principal".into(), "Second Principal".into()],
            people: vec![
                person(2, "Firm Principal", true, true),
                person(3, "Billing Member", false, true),
                person(4, "Contract Counsel", false, false),
            ],
            matters: vec![("sample".into(), "Sample matter".into())],
        }
    }

    /// Rates lists every billable person with their default, history and matter rates; only a principal sees the forms
    /// (Waleed, 2026-12-05).
    #[test]
    fn only_a_principal_gets_the_rate_forms() {
        let view = RatesView {
            common: common(),
            firms: vec![firm(true)],
            flash: None,
            error: None,
        };
        let html = dioxus_ssr::render_element(rates_body(&view));
        for name in ["Firm Principal", "Billing Member", "Contract Counsel"] {
            assert!(
                html.contains(&format!("Default hourly rate for {name}")),
                "{name}"
            );
        }
        assert!(html.contains("Set by the firm’s principals: Firm Principal and Second Principal"));
        assert!(html.contains("Sample matter: $400 / hr"), "{html}");
        assert!(html.contains("Rate on one matter"));
        assert!(
            html.contains("Add Billing Member"),
            "a member can be named a principal"
        );
        assert!(html.contains("Remove Firm Principal"));
        assert!(
            !html.contains("Add Contract Counsel"),
            "only members can be principals"
        );
        let view = RatesView {
            firms: vec![firm(false)],
            ..view
        };
        let html = dioxus_ssr::render_element(rates_body(&view));
        assert!(!html.contains("Default hourly rate for"));
        assert!(!html.contains("Rate on one matter"));
        assert!(html.contains("Ask Firm Principal and Second Principal to change one."));
        assert!(html.contains("$325 / hr"), "everyone can read the rates");
    }

    #[test]
    fn settings_send_rates_to_their_page() {
        let html = dioxus_ssr::render_element(settings_body(&SettingsView {
            common: common(),
            flash: None,
            error: None,
        }));
        assert!(html.contains(&format!("href=\"{RATES_PATH}\"")));
        assert!(!html.contains("Both partners"));
        assert!(!html.contains("hourly_rate"));
    }

    /// Every billing page reads the signed-in lawyer's own matters from the store: their time, rates, cycles,
    /// invoices and payments, and nothing from a matter they are not on.
    #[cfg(feature = "server")]
    #[tokio::test]
    #[allow(
        clippy::too_many_lines,
        reason = "One seeded firm feeds all six pages."
    )]
    async fn each_page_reads_the_lawyers_own_matters() {
        use crate::workspace_agenda::server_harness::serve;
        use store::matter_invoices::{NewPayment, NewRecord, Source, Status};
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        use store::time_entries::{NewTimeEntry, TimeEntrySource};

        with_postgres(async {
            let db = uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "billing-pages").await;
            let hourly = seed_project_on_firm(&db, Some(firm), "Hourly matter").await;
            let plan = seed_project_on_firm(&db, Some(firm), "Plan matter").await;
            let elsewhere = seed_project_on_firm(&db, Some(firm), "Someone else's matter").await;
            for p in [&hourly, &plan] {
                store::projects::designate_dri(&db, p.id, lawyer, store::projects::DriSide::Lawyer)
                    .await
                    .unwrap();
                store::test_support::seed_signed_onboarding(&db, p.id, lawyer).await;
            }
            let plan_id: Uuid = sqlx::query_scalar(
                "INSERT INTO legal_plan (firm_id,name,acceptance_sla_hours,turnaround_sla_days) \
                 VALUES ($1,'Synthetic plan',24,7) RETURNING id",
            )
            .bind(firm)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            sqlx::query(
                "UPDATE project SET legal_plan_id=$1, plan_case_number='SYNTHETIC' WHERE id=$2",
            )
            .bind(plan_id)
            .bind(plan.id)
            .execute(pg.pool())
            .await
            .unwrap();
            let today = chrono::Utc::now().date_naive();
            for (project, rate, since) in [
                (None, 30_000, today - chrono::Days::new(60)),
                (Some(hourly.id), 33_000, today - chrono::Days::new(45)),
                (Some(hourly.id), 35_000, today - chrono::Days::new(30)),
                (None, 40_000, today + chrono::Days::new(30)),
            ] {
                store::attorney_rates::set_hourly_rate(
                    &pg,
                    store::attorney_rates::NewAttorneyRate {
                        person_id: lawyer,
                        project_id: project,
                        hourly_rate_cents: rate,
                        effective_on: since,
                    },
                )
                .await
                .unwrap();
            }
            for (project, minutes, billable) in
                [(&hourly, 90, true), (&hourly, 30, false), (&plan, 60, true)]
            {
                store::time_entries::create(
                    &pg,
                    project.id,
                    lawyer,
                    &NewTimeEntry {
                        attorney_id: lawyer,
                        performed_on: today,
                        minutes,
                        description: format!("Synthetic {minutes} minutes"),
                        activity: None,
                        billable,
                        rate_cents_per_hour: 30_000,
                        source: TimeEntrySource::Manual,
                    },
                )
                .await
                .unwrap();
            }
            store::billing_cycles::set(
                &pg,
                hourly.id,
                lawyer,
                store::billing_cycles::Cycle {
                    cadence: store::billing_cycles::Cadence::Biweekly,
                    starts_on: today - chrono::Days::new(3),
                },
            )
            .await
            .unwrap();
            store::timers::start_timer(&pg, lawyer, hourly.id, None)
                .await
                .unwrap();
            let record = |reference: &str, status: Status, due: i64| NewRecord {
                source: Source::Check,
                external_id: format!("check-{reference}"),
                amount_cents: 50_000,
                currency: "USD".into(),
                status,
                reference: Some(reference.into()),
                issued_on: Some(today - chrono::Days::new(40)),
                due_on: Some(today + chrono::TimeDelta::days(due)),
                payer: None,
                memo: None,
                client_visible: false,
                receipt_document_id: None,
            };
            let overdue = store::matter_invoices::record(
                hourly.id,
                Some(lawyer),
                &record("INV-1", Status::Sent, -10),
            )
            .await
            .unwrap();
            store::matter_invoices::record_payment(
                hourly.id,
                overdue.id,
                Some(lawyer),
                &NewPayment {
                    amount_cents: 10_000,
                    received_on: today,
                    source: Source::Check,
                    external_id: None,
                    payer: None,
                    memo: None,
                    client_visible: false,
                },
            )
            .await
            .unwrap();
            for (reference, status, due) in [
                ("INV-2", Status::Sent, 10),
                ("INV-3", Status::Paid, 10),
                ("INV-4", Status::Void, 10),
                ("INV-5", Status::Uncollectible, 10),
                ("INV-6", Status::Draft, 10),
            ] {
                store::matter_invoices::record(
                    hourly.id,
                    Some(lawyer),
                    &record(reference, status, due),
                )
                .await
                .unwrap();
            }
            store::matter_invoices::record(elsewhere.id, None, &record("INV-X", Status::Sent, 10))
                .await
                .unwrap();
            macro_rules! as_lawyer {
                ($query:expr, $loader:expr) => {
                    serve(ViewerRole::Admin, Some(lawyer), $query, db.clone(), $loader)
                        .await
                        .unwrap()
                };
            }

            let matters = as_lawyer!("q=hourly", get_billing_matters());
            assert_eq!(matters.rows.len(), 1);
            assert_eq!(matters.rows[0].unbilled_minutes, 120);
            assert_eq!(matters.common.timer.as_deref(), Some(hourly.code.as_str()));
            let html = dioxus_ssr::render_element(matters_body(&matters));
            assert!(
                html.contains("Hourly matter") && html.contains("Hourly"),
                "{html}"
            );
            let all = as_lawyer!("", get_billing_matters());
            assert_eq!(all.rows.len(), 2, "the other matter stays off the page");
            assert!(dioxus_ssr::render_element(matters_body(&all)).contains("Legal plan"));

            let sent = as_lawyer!("tab=sent", get_billing_invoices());
            let statuses: Vec<_> = sent
                .sent
                .iter()
                .map(|i| (i.reference.as_str(), i.status.as_str()))
                .collect();
            for expected in [
                ("INV-1", "overdue"),
                ("INV-2", "sent"),
                ("INV-3", "paid"),
                ("INV-4", "void"),
                ("INV-5", "uncollectible"),
            ] {
                assert!(statuses.contains(&expected), "{statuses:?}");
            }
            assert!(
                !statuses.iter().any(|(r, _)| *r == "INV-X" || *r == "INV-6"),
                "{statuses:?}"
            );
            assert_eq!(sent.collected_cents, 10_000);
            assert_eq!(sent.plans.len(), 1);
            assert_eq!(sent.plans[0].unbilled_minutes, 60);
            let html = dioxus_ssr::render_element(invoices_body(&sent));
            assert!(
                html.contains("Overdue")
                    && html.contains("Uncollectible")
                    && html.contains("INV-1"),
                "{html}"
            );
            let claims = as_lawyer!("tab=claims", get_billing_invoices());
            assert!(dioxus_ssr::render_element(invoices_body(&claims)).contains("Open claims"));
            let drafts = as_lawyer!("tab=bogus", get_billing_invoices());
            assert_eq!(drafts.tab, "drafts");
            assert!(
                dioxus_ssr::render_element(invoices_body(&drafts)).contains("No drafts waiting")
            );
            let now = chrono::Utc::now();
            for (project, trust_state) in [(&hourly, None), (&plan, Some("CA"))] {
                store::billing_batches::insert(
                    &pg,
                    &store::billing_batches::MatterBillingBatch {
                        id: Uuid::now_v7(),
                        project_id: project.id,
                        status: "pending".into(),
                        reference: "Synthetic draft".into(),
                        contact_name: "Synthetic Client".into(),
                        contact_email: "client@example.com".into(),
                        billed_person_id: None,
                        stripe_account_id: trust_state.map(|_| "acct_synthetic".into()),
                        stripe_iolta: trust_state.is_some(),
                        trust_state: trust_state.map(str::to_owned),
                        stripe_invoice_id: None,
                        due_date: today + chrono::Days::new(14),
                        first_attempted_at: None,
                        line_items: serde_json::json!([]),
                        total_cents: 42_000,
                        currency: "USD".into(),
                        entry_ids: vec![Uuid::now_v7()],
                        cost_ids: Vec::new(),
                        matter_invoice_id: None,
                        destination_approval_id: None,
                        flat_fee_cents: None,
                        actor_id: lawyer,
                        inserted_at: now,
                        updated_at: now,
                    },
                )
                .await
                .unwrap();
            }
            let waiting = as_lawyer!("", get_billing_invoices());
            assert_eq!(waiting.drafts.len(), 2);
            for (matter, account) in [
                (&hourly, PaidInto::Operating),
                (&plan, PaidInto::Trust(Some("CA".into()))),
            ] {
                let draft = waiting.drafts.iter().find(|d| d.code == matter.code);
                let draft = draft.unwrap();
                assert_eq!((draft.entries, draft.total_cents), (1, 42_000));
                assert_eq!(draft.paid_into, account);
            }

            for which in ["which=cur", "which=prev", "which=all"] {
                let reports = as_lawyer!(which, get_billing_reports());
                let html = dioxus_ssr::render_element(reports_body(&reports));
                if which == "which=prev" {
                    assert!(reports.matters.is_empty(), "nothing was logged last month");
                    assert!(html.contains("No time in this period."), "{html}");
                } else {
                    let me = reports.keepers.iter().find(|k| k.id == lawyer).unwrap();
                    assert_eq!((me.billable_minutes, me.other_minutes), (150, 30));
                    assert_eq!(reports.matters.len(), 2);
                    assert!(html.contains("Plan matter"), "{html}");
                }
            }

            let settings = as_lawyer!("flash=Saved", get_billing_settings());
            assert_eq!(settings.flash.as_deref(), Some("Saved"));
            let cycle = settings.common.cycle(&hourly.code).unwrap();
            assert!(cycle.own && cycle.cadence == "biweekly");
            assert!(!settings.common.cycle(&plan.code).unwrap().own);
            let html = dioxus_ssr::render_element(settings_body(&settings));
            assert!(
                html.contains("(default)") && html.contains("Every two weeks"),
                "{html}"
            );

            let owner = store::persons::find_or_create(
                &db,
                &store::persons::NewPerson::new("Synthetic Owner", "owner-rates@test.invalid"),
            )
            .await
            .unwrap()
            .id;
            let every_firm = serve(
                ViewerRole::Owner,
                Some(owner),
                "",
                db.clone(),
                get_billing_rates(),
            )
            .await
            .unwrap();
            assert!(
                every_firm.firms.iter().any(|f| f.id == firm),
                "an Owner outside every firm sees each firm's rates"
            );
            let rates = as_lawyer!("error=Refused", get_billing_rates());
            assert_eq!(rates.error.as_deref(), Some("Refused"));
            let firm_rates = rates.firms.iter().find(|f| f.id == firm).unwrap();
            let me = firm_rates.people.iter().find(|p| p.id == lawyer).unwrap();
            assert_eq!(me.default_cents, Some(30_000));
            assert!(me
                .history
                .iter()
                .any(|l| l.scope == "Hourly matter" && l.current));
            for replaced_or_upcoming in [33_000, 40_000] {
                let line = me.history.iter().find(|l| l.cents == replaced_or_upcoming);
                assert!(!line.unwrap().current);
            }
            let html = dioxus_ssr::render_element(rates_body(&rates));
            assert!(
                html.contains("upcoming") && html.contains("Hourly matter: $350 / hr"),
                "{html}"
            );

            let expenses = as_lawyer!("show=all", get_billing_expenses());
            assert_eq!(expenses.show, "all");
            assert!(expenses.rows.is_empty());
            assert!(dioxus_ssr::render_element(expenses_body(&expenses))
                .contains("No expenses recorded yet."));
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(store::test_support::MemoryStorage::default());
            for (project, payee) in [
                (&hourly, "Example County Clerk"),
                (&plan, "Example Recorder"),
                (&elsewhere, "Example Courier"),
            ] {
                let expense = store::project_costs::HandExpense {
                    key: Uuid::now_v7(),
                    occurred_on: today,
                    payee,
                    category: model::documents::ExpenseCategory::CourtFilingFee,
                    description: "Synthetic filing fee",
                    amount_cents: 27_000,
                    filename: "receipt.pdf",
                    content_type: "application/pdf",
                    bytes: b"%PDF-1.4 synthetic receipt",
                };
                store::project_costs::create_hand_entered(
                    &db, &storage, &pg, project.id, lawyer, &expense,
                )
                .await
                .unwrap();
            }
            let expenses = as_lawyer!("", get_billing_expenses());
            assert_eq!(expenses.show, "unbilled");
            let costs: Vec<_> = expenses
                .rows
                .iter()
                .map(|row| (row.code.as_str(), row.payee.as_str(), row.receipt.is_some()))
                .collect();
            assert_eq!(
                costs,
                [
                    (hourly.code.as_str(), "Example County Clerk", true),
                    (plan.code.as_str(), "Example Recorder", true),
                ],
                "only the lawyer's own matters' costs, one day's in matter order"
            );

            let clerk = serve(
                ViewerRole::Client,
                Some(lawyer),
                "",
                db.clone(),
                get_billing_settings(),
            )
            .await;
            assert!(clerk.is_err(), "billing is for the lawyer tier");

            // Each page needs a known attorney, a disputed invoice says so, and two matters' ledgers read in order.
            assert!(serve(
                ViewerRole::Admin,
                None,
                "",
                db.clone(),
                get_billing_matters()
            )
            .await
            .is_err());
            store::matter_invoices::record(
                hourly.id,
                Some(lawyer),
                &record("INV-7", Status::Disputed, 10),
            )
            .await
            .unwrap();
            let sent = as_lawyer!("tab=sent", get_billing_invoices());
            assert!(sent
                .sent
                .iter()
                .any(|i| i.reference == "INV-7" && i.status == "disputed"));
            assert_eq!(
                as_lawyer!("which=bogus", get_billing_reports()).which,
                "cur"
            );
            assert_eq!(rate_text(None), "No default rate");
            store::test_support::hide_table(&pg, "onboarding_signature_evidence").await;
            let unavailable = serve(
                ViewerRole::Admin,
                Some(lawyer),
                "",
                db.clone(),
                get_billing_matters(),
            )
            .await;
            assert!(unavailable.is_err());
            store::test_support::restore_table(&pg, "onboarding_signature_evidence").await;
            // A matter or firm deleted while the page loads is named plainly or left out.
            for (before, gone) in [
                (
                    "SELECT * FROM project WHERE id=$1",
                    format!("DELETE FROM project WHERE id = '{}'", hourly.id),
                ),
                (
                    "FROM firm WHERE id=$1",
                    format!("DELETE FROM firm WHERE id = '{firm}'"),
                ),
            ] {
                let gone =
                    format!("BEGIN; SET LOCAL session_replication_role = replica; {gone}; COMMIT");
                let absent = store::faulty_postgres::refused_after_interleaving(
                    &pg,
                    before,
                    &gone,
                    &mut |db, _| {
                        Box::pin(async move {
                            let role = ViewerRole::Admin;
                            let read = serve(role, Some(lawyer), "", db, get_billing_rates());
                            let firms = read.await.unwrap().firms;
                            let mut lines = firms
                                .iter()
                                .flat_map(|f| &f.people)
                                .flat_map(|p| &p.history);
                            firms.is_empty() || lines.any(|line| line.scope == "A matter")
                        })
                    },
                )
                .await;
                assert!(absent, "{before}");
            }
        })
        .await;
    }
}
