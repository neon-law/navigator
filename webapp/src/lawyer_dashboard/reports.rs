//! The Reports page in the prototype's layout (`guieb-shook/navigator/v1/pages-reports.js`), over the same
//! participating matters that supply the workbench. It reports profitability and efficiency, not activity counts
//! (Waleed, 2026-12-05):
//!
//! - **Figures:** billable hours and the value worked, realization (billed against billed plus written off),
//!   collection (collected against invoiced), the effective hourly rate (cash in over billable hours) and open
//!   receivables, all from [`store::financial_reports`].
//! - **Tables:** hours and fees by attorney, and worked, invoiced, collected, effective rate and net by matter and by
//!   practice area; work-in-progress and receivables aging as of today.
//! - The **Contingency Pipeline**, the **conflicts check** (a name searched across every client and contact on the
//!   viewer's matters, with the conflict graph's own findings beneath) and the **Profit Digest**.
use std::collections::BTreeMap;

use chrono::NaiveDate;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::billing_entry::{dollars, hours};
use crate::redesign::ic;

/// One row of a financial table: an attorney, a matter, a practice area or the firm. Amounts are cents.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct FinRow {
    label: String,
    /// The matter's billing tab, for a matter row.
    href: Option<String>,
    billable_minutes: i64,
    other_minutes: i64,
    worked: i64,
    billed: i64,
    written_off: i64,
    /// Billable work not yet invoiced or written off (attorney rows).
    unbilled: i64,
    invoiced: i64,
    collected: i64,
    cash: i64,
    unbilled_costs: i64,
}

impl FinRow {
    #[cfg(feature = "server")]
    fn add(&mut self, other: &Self) {
        self.billable_minutes += other.billable_minutes;
        self.other_minutes += other.other_minutes;
        self.worked += other.worked;
        self.billed += other.billed;
        self.written_off += other.written_off;
        self.unbilled += other.unbilled;
        self.invoiced += other.invoiced;
        self.collected += other.collected;
        self.cash += other.cash;
        self.unbilled_costs += other.unbilled_costs;
    }

    fn realization(&self) -> Option<i64> {
        percent(self.billed, self.billed + self.written_off)
    }

    fn collection(&self) -> Option<i64> {
        percent(self.collected, self.invoiced)
    }

    fn effective_rate(&self) -> Option<i64> {
        per_hour(self.cash, self.billable_minutes)
    }

    fn net(&self) -> i64 {
        self.cash - self.unbilled_costs
    }
}

/// `part ÷ whole` as a whole percentage, rounded, or `None` when there is nothing to divide by.
fn percent(part: i64, whole: i64) -> Option<i64> {
    (whole > 0).then(|| (part * 100 + whole / 2) / whole)
}

/// Cents per hour from `cents` over `minutes`, or `None` for no hours.
fn per_hour(cents: i64, minutes: i64) -> Option<i64> {
    (minutes > 0).then(|| cents * 60 / minutes)
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Measures {
    start: Option<NaiveDate>,
    firm: FinRow,
    attorneys: Vec<FinRow>,
    matters: Vec<FinRow>,
    practices: Vec<FinRow>,
    /// Unbilled work and open receivables by age: 0–30, 31–60, 61–90 and over 90 days.
    wip: [i64; 4],
    receivables: [i64; 4],
    finances: BTreeMap<String, ProfitSummary>,
}

pub const PATH: &str = "/app/lawyer/reports";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ProfitSummary {
    name: String,
    cash: Option<String>,
    scored: Option<usize>,
    unanswered: Option<usize>,
}

/// One name found by the conflicts check: who, their role on the matter, which side, and the matter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictHit {
    pub(crate) name: String,
    pub(crate) role: String,
    pub(crate) side: String,
    pub(crate) code: String,
}

/// The conflicts check (Reports, and the Client step of New matter): every client and contact on `projects` whose
/// name contains `query`, ignoring case. A query of fewer than two characters finds nothing.
#[cfg(feature = "server")]
pub(crate) async fn conflict_search(
    db: &store::application_store::ApplicationStore,
    projects: &[store::projects::Project],
    query: &str,
) -> Result<Vec<ConflictHit>, ServerFnError> {
    let query = query.trim();
    if query.chars().count() < 2 {
        return Ok(Vec::new());
    }
    let needle = query.to_lowercase();
    let mut hits = Vec::new();
    for project in projects {
        for card in
            crate::workspace_contacts::matter_contacts(db, project.id, &project.code).await?
        {
            if card.name.to_lowercase().contains(&needle) {
                hits.push(ConflictHit {
                    name: card.name,
                    role: card.role,
                    side: card.side,
                    code: project.code.clone(),
                });
            }
        }
    }
    Ok(hits)
}

/// One conflicts-check hit: the person's role, tinted by side, their name and the matter.
pub(crate) fn conflict_hit(hit: &ConflictHit) -> Element {
    rsx! {
        div { class: "conf-hit",
            span { class: match hit.side.as_str() { "client" => "tag green", "other-side" => "tag red", _ => "tag grey" }, "{hit.role}" }
            b { "{hit.name}" }
            a { class: "code", href: "/app/projects/{hit.code}/contacts", "{hit.code}" }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Report {
    shell: crate::inbox::InboxShell,
    role: crate::people::ViewerRole,
    logo: Option<crate::components::AppLogo>,
    firm: Option<uuid::Uuid>,
    today: NaiveDate,
    /// `month`, `quarter` or `year` (six months).
    range: String,
    measures: Measures,
    pipeline: crate::projected_cash::PipelineCardView,
    conflicts: Vec<super::ConflictFindingView>,
    conflict_query: String,
    conflict_hits: Vec<ConflictHit>,
}

/// The weeks the range covers.
#[cfg(feature = "server")]
fn weeks(range: &str) -> u64 {
    match range {
        "month" => 5,
        "year" => 26,
        _ => 13,
    }
}

#[server]
async fn load_report() -> Result<Report, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(load_scoped_report())).await
}

#[cfg(feature = "server")]
async fn load_scoped_report() -> Result<Report, ServerFnError> {
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Query {
        range: Option<String>,
        conflict: Option<String>,
    }
    let db = consume_context::<store::application_store::ApplicationStore>();
    let scope = crate::workspace_agenda::project_scope(&db).await?;
    let actor = crate::admin_listing::injected_person_id().await;
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Query>, _>().await?;
    let range = match query.range.as_deref() {
        Some("month") => "month",
        Some("year") => "year",
        _ => "quarter",
    };
    let (measures, pipeline, conflicts) = tokio::join!(
        load(&db, &scope.projects, scope.role, actor, weeks(range)),
        crate::projected_cash::derive::load_pipeline(&db, actor, &scope.projects),
        super::conflict_findings_for_projects(&db, &scope.projects),
    );
    let conflict_query = query.conflict.unwrap_or_default().trim().to_string();
    let conflict_hits = conflict_search(&db, &scope.projects, &conflict_query).await?;
    Ok(Report {
        shell: crate::inbox::inbox_shell(scope.role).await,
        role: scope.role,
        logo: crate::app_chrome::app_logo_from_context().await,
        firm: scope.firm,
        today: chrono::Utc::now().date_naive(),
        range: range.into(),
        measures: measures?,
        pipeline,
        conflicts: conflicts?,
        conflict_query,
        conflict_hits,
    })
}

#[cfg(feature = "server")]
async fn load(
    db: &store::application_store::ApplicationStore,
    projects: &[store::projects::Project],
    role: crate::people::ViewerRole,
    actor: Option<uuid::Uuid>,
    weeks: u64,
) -> Result<Measures, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(server_error)?;
    let today = chrono::Utc::now().date_naive();
    let window = store::financial_reports::Window {
        start: today - chrono::Days::new(weeks * 7),
        end: today,
        today,
    };
    let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
    let figures = store::financial_reports::financials(&pg, &ids, window)
        .await
        .map_err(server_error)?;
    let names: BTreeMap<_, _> =
        store::persons::find_by_ids(db, &figures.attorneys.keys().copied().collect::<Vec<_>>())
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
    let mut result = Measures {
        start: Some(window.start),
        wip: figures.wip,
        receivables: figures.receivables,
        ..Measures::default()
    };
    let labels = store::project_labels::active_for_projects(&pg, &ids)
        .await
        .map_err(server_error)?;
    let mut practices: BTreeMap<String, FinRow> = BTreeMap::new();
    for project in projects {
        let Some(f) = figures.matters.get(&project.id) else {
            continue;
        };
        let row = FinRow {
            label: project.name.clone(),
            href: Some(format!("/app/projects/{}/billing", project.code)),
            billable_minutes: f.billable_minutes,
            other_minutes: f.other_minutes,
            worked: f.worked_cents,
            billed: f.billed_cents,
            written_off: f.written_off_cents,
            unbilled: 0,
            invoiced: f.invoiced_cents,
            collected: f.collected_cents,
            cash: f.cash_cents,
            unbilled_costs: f.unbilled_costs_cents,
        };
        let practice = practice_area(
            labels.get(&project.id).map_or(&[][..], Vec::as_slice),
            project.kit_version.as_deref(),
        );
        practices
            .entry(practice.clone())
            .or_insert_with(|| FinRow {
                label: practice,
                ..FinRow::default()
            })
            .add(&row);
        result.firm.add(&row);
        result.matters.push(row);
    }
    result.practices = practices.into_values().collect();
    for (id, f) in &figures.attorneys {
        result.attorneys.push(FinRow {
            label: names
                .get(id)
                .cloned()
                .unwrap_or_else(|| "Unknown timekeeper".into()),
            billable_minutes: f.billable_minutes,
            other_minutes: f.other_minutes,
            worked: f.worked_cents,
            billed: f.billed_cents,
            written_off: f.written_off_cents,
            unbilled: f.unbilled_cents,
            ..FinRow::default()
        });
    }
    result
        .attorneys
        .sort_by(|a, b| b.worked.cmp(&a.worked).then(a.label.cmp(&b.label)));
    for rows in [&mut result.matters, &mut result.practices] {
        rows.sort_by(|a, b| b.net().cmp(&a.net()).then(a.label.cmp(&b.label)));
    }
    result.finances = profit_summaries(db, &pg, projects, role, actor).await?;
    Ok(result)
}

/// A matter's practice area as the Matters list shows it: its labels in a practice-area category (any label, when
/// none is), else the Kit version's practice area (`{jurisdiction}/{practice_area}/{version}`) in words.
#[cfg(feature = "server")]
fn practice_area(labels: &[store::project_labels::Label], kit: Option<&str>) -> String {
    let practice: Vec<&str> = labels
        .iter()
        .filter(|l| l.category.to_lowercase().contains("practice"))
        .map(|l| l.name.as_str())
        .collect();
    let names = if practice.is_empty() {
        labels.iter().map(|l| l.name.as_str()).collect()
    } else {
        practice
    };
    if !names.is_empty() {
        return names.join(", ");
    }
    kit.and_then(|kit| kit.split('/').nth(1))
        .filter(|area| !area.is_empty())
        .map_or_else(
            || "No practice area".to_string(),
            |area| {
                let words = area.replace(['-', '_'], " ");
                let mut chars = words.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                })
            },
        )
}

#[cfg(feature = "server")]
async fn profit_summaries(
    db: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    projects: &[store::projects::Project],
    role: crate::people::ViewerRole,
    actor: Option<uuid::Uuid>,
) -> Result<BTreeMap<String, ProfitSummary>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use std::collections::BTreeSet;
    let mut finances = BTreeMap::new();
    if role.is_admin_tier() {
        let allowed = store::firm_capability::allowed_firm_ids(
            db,
            super::store_role(role),
            actor,
            store::firm_capability::FirmCapability::ViewDirectory,
        )
        .await
        .map_err(server_error)?;
        for id in projects
            .iter()
            .filter_map(|p| p.firm_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|id| allowed.contains(id))
        {
            if let Some(firm) = store::firms::find_by_id(db, id)
                .await
                .map_err(server_error)?
            {
                let (cash, calibration) = tokio::join!(
                    crate::projected_cash::derive::load_firm(db, actor, id),
                    crate::outcome_calibration::derive::load_firm(db, actor, id),
                );
                finances.insert(
                    id.to_string(),
                    ProfitSummary {
                        name: firm.name,
                        cash: (!cash.unavailable).then_some(cash.expected_cash),
                        scored: (!calibration.unavailable).then_some(calibration.scored_matters),
                        unanswered: if role.is_owner() {
                            Some(
                                store::firm_digest::needs_you(pg, id, chrono::Utc::now())
                                    .await
                                    .map_err(server_error)?
                                    .len(),
                            )
                        } else {
                            None
                        },
                    },
                );
            }
        }
    }
    Ok(finances)
}

fn range_href(firm: Option<uuid::Uuid>, range: &str) -> String {
    match firm {
        Some(firm) => format!("{PATH}?range={range}&firm={firm}"),
        None => format!("{PATH}?range={range}"),
    }
}

fn pct(value: Option<i64>) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v}%"))
}

fn rate(value: Option<i64>) -> String {
    value.map_or_else(|| "—".into(), |cents| format!("{} / hr", dollars(cents)))
}

fn stats(m: &Measures) -> Element {
    let f = &m.firm;
    let open: i64 = m.receivables.iter().sum();
    rsx! {
        div { class: "stats",
            div { class: "card stat", span { class: "label", "Billable hours" } span { class: "v", "{hours(f.billable_minutes)}" }
                span { class: "s", "{dollars(f.worked)} worked at standard rates" }
            }
            div { class: "card stat", span { class: "label", "Realization" } span { class: "v", "{pct(f.realization())}" }
                span { class: "s", "{dollars(f.billed)} billed · {dollars(f.written_off)} written off" }
            }
            div { class: "card stat", span { class: "label", "Collection" } span { class: "v", "{pct(f.collection())}" }
                span { class: "s", "{dollars(f.collected)} of {dollars(f.invoiced)} invoiced" }
            }
            div { class: "card stat", span { class: "label", "Effective rate" } span { class: "v", "{rate(f.effective_rate())}" }
                span { class: "s", "{dollars(f.cash)} received ÷ billable hours" }
            }
            div { class: "card stat", span { class: "label", "Open receivables" } span { class: "v", "{dollars(open)}" }
                span { class: if m.receivables[3] > 0 { "s bad" } else { "s" }, "{dollars(m.receivables[3])} over 90 days" }
            }
        }
    }
}

fn attorneys(rows: &[FinRow]) -> Element {
    rsx! {
        // A wide table scrolls sideways on a narrow screen; the region takes focus so a keyboard can scroll it.
        div { class: "card table-wrap", tabindex: "0", role: "region", "aria-label": "Hours and fees by attorney",
            div { class: "card-head", h2 { "Hours and fees by attorney" } span { class: "sub", "Time performed in the range, at each entry’s own rate" } }
            if rows.is_empty() {
                div { class: "empty", "No time in this range." }
            } else {
                table { class: "table",
                    thead { tr { th { "Attorney" } th { class: "r", "Billable h" } th { class: "r hide-sm", "Other h" } th { class: "r", "Worked" }
                        th { class: "r hide-sm", "Billed" } th { class: "r", "Realization" } th { class: "r hide-sm", "Unbilled" } } }
                    tbody {
                        for row in rows {
                            tr {
                                td { b { "{row.label}" } }
                                td { class: "r num", "{hours(row.billable_minutes)}" }
                                td { class: "r num hide-sm", "{hours(row.other_minutes)}" }
                                td { class: "r num", "{dollars(row.worked)}" }
                                td { class: "r num hide-sm", "{dollars(row.billed)}" }
                                td { class: "r num", "{pct(row.realization())}" }
                                td { class: "r num hide-sm", "{dollars(row.unbilled)}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Worked, invoiced, collected, effective rate and net, one row per matter or practice area, with the firm's total.
fn profitability(title: &str, first: &str, rows: &[FinRow], total: &FinRow) -> Element {
    rsx! {
        div { class: "card table-wrap", tabindex: "0", role: "region", "aria-label": "{title}",
            div { class: "card-head", h2 { "{title}" } span { class: "sub", "Net is cash received less costs advanced and not billed" } }
            if rows.is_empty() {
                div { class: "empty", "No billing activity in this range." }
            } else {
                table { class: "table",
                    thead { tr { th { "{first}" } th { class: "r hide-sm", "Hours" } th { class: "r hide-sm", "Worked" } th { class: "r", "Invoiced" }
                        th { class: "r hide-sm", "Collected" } th { class: "r hide-sm", "Effective rate" } th { class: "r", "Net" } } }
                    tbody {
                        for row in rows {
                            tr {
                                td { if let Some(href) = &row.href { a { href: "{href}", "{row.label}" } } else { b { "{row.label}" } } }
                                td { class: "r num hide-sm", "{hours(row.billable_minutes)}" }
                                td { class: "r num hide-sm", "{dollars(row.worked)}" }
                                td { class: "r num", "{dollars(row.invoiced)}" }
                                td { class: "r num hide-sm", "{dollars(row.collected)}" }
                                td { class: "r num hide-sm", "{rate(row.effective_rate())}" }
                                td { class: if row.net() < 0 { "r num bad" } else { "r num" }, b { "{dollars(row.net())}" } }
                            }
                        }
                        tr { class: "grp",
                            td { "Firm" }
                            td { class: "r num hide-sm", "{hours(total.billable_minutes)}" }
                            td { class: "r num hide-sm", "{dollars(total.worked)}" }
                            td { class: "r num", "{dollars(total.invoiced)}" }
                            td { class: "r num hide-sm", "{dollars(total.collected)}" }
                            td { class: "r num hide-sm", "{rate(total.effective_rate())}" }
                            td { class: "r num", b { "{dollars(total.net())}" } }
                        }
                    }
                }
            }
        }
    }
}

const AGES: [&str; 4] = ["0–30 days", "31–60 days", "61–90 days", "Over 90 days"];

/// Work in progress and receivables, each by age as of today.
fn aging(m: &Measures) -> Element {
    let series = [
        (
            "Unbilled work",
            "Billable time not yet invoiced, by days since it was performed",
            m.wip,
        ),
        (
            "Receivables",
            "Open invoice balances, by days past due",
            m.receivables,
        ),
    ];
    rsx! {
        div { class: "rep-grid",
            for (title, sub, buckets) in series {
                div { class: "card",
                    div { class: "card-head", h2 { "{title}" } span { class: "sub", "{sub}" } }
                    div { class: "card-body", {money_bars(&buckets)} }
                }
            }
        }
    }
}

/// The prototype's `hbars` for amounts: one row per age, a bar against the largest, each labelled in dollars.
fn money_bars(buckets: &[i64; 4]) -> Element {
    let max = buckets.iter().copied().max().unwrap_or(0).max(1);
    rsx! {
        div { class: "hbars",
            for (label, cents) in AGES.iter().zip(buckets) {
                div { class: "hb-row",
                    div { class: "hb-label", "{label}" }
                    div { class: "hb-track",
                        div { class: "hb-bar", style: "width:{cents * 100 / max}%", title: "{label}: {dollars(*cents)}", "data-tip": "{label}: {dollars(*cents)}" }
                    }
                    div { class: "hb-v", "{dollars(*cents)}" }
                }
            }
        }
    }
}

fn pipeline(view: &crate::projected_cash::PipelineCardView) -> Element {
    rsx! {
        div { class: "card table-wrap", tabindex: "0", role: "region", "aria-label": "Contingency Pipeline",
            div { class: "card-head", h2 { "Contingency Pipeline" }
                span { class: "sub", "Expected cash from open contingent matters, from the odds on each. A range, never a promise." }
            }
            if view.unavailable {
                div { class: "card-body", div { class: "callout warn", "The pipeline could not be loaded." } }
            } else if view.matters.is_empty() {
                div { class: "empty", "No open contingent matters." }
            } else {
                table { class: "table",
                    thead { tr { th { "Matter" } th { class: "hide-sm", "Estimate" } th { class: "r hide-sm", "Range" } th { class: "r", "Expected net" } } }
                    tbody {
                        for row in &view.matters {
                            tr { "data-href": "/app/projects/{row.code}",
                                td { a { class: "code", href: "/app/projects/{row.code}", "{row.code}" }
                                    if row.stale { " " span { class: "tag amber", "Stale" } } }
                                td { class: "hide-sm", if row.source.is_empty() { span { class: "muted", "No odds yet" } } else { "{row.source}" } }
                                td { class: "r hide-sm", "{row.range.clone().unwrap_or_default()}" }
                                td { class: "r", b { "{row.expected_value.clone().unwrap_or_else(|| \"—\".into())}" } }
                            }
                        }
                        tr { class: "grp", td { colspan: "3", "Total · costs at risk {view.costs_at_risk}" } td { class: "r", b { "{view.expected_net}" } } }
                    }
                }
            }
        }
    }
}

fn conflicts(view: &Report) -> Element {
    let q = &view.conflict_query;
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "Conflicts check" } span { class: "sub", "Clients and every contact on your matters" } }
            div { class: "card-body",
                form { method: "get", action: PATH, role: "search",
                    input { r#type: "hidden", name: "range", value: "{view.range}" }
                    if let Some(firm) = view.firm { input { r#type: "hidden", name: "firm", value: "{firm}" } }
                    input { class: "field", r#type: "search", name: "conflict", value: "{q}", "aria-label": "Name to check",
                        placeholder: "Type a name and press Enter" }
                }
                div { class: "conf-res",
                    if q.chars().count() > 1 {
                        if view.conflict_hits.is_empty() {
                            div { class: "callout accent", style: "margin-top:10px", "No one by that name on your matters." }
                        }
                        for hit in &view.conflict_hits { {conflict_hit(hit)} }
                    } else {
                        div { class: "small muted", style: "margin-top:8px", "Searches the names on your matters. The conflict graph’s own findings are below." }
                    }
                }
            }
            div { class: "card-head", style: "border-top:1px solid var(--rule)", h2 { "Conflict findings" } span { class: "sub", "{view.conflicts.len()}" } }
            if view.conflicts.is_empty() {
                div { class: "card-body small muted", "No conflict findings across your matters." }
            } else {
                ul { class: "feed",
                    for finding in &view.conflicts {
                        li {
                            span { class: "ic", style: if finding.severity == "Block" { "color:var(--red)" } else { "" }, {ic("flag")} }
                            div { "{finding.explanation}"
                                div { class: "meta",
                                    span { class: if finding.severity == "Block" { "tag red" } else { "tag amber" }, "{finding.severity}" }
                                    " {finding.confidence_pct}% confidence · "
                                    a { class: "link", href: "/app/lawyer/disclosures", "Disclosures" } " · "
                                    a { class: "link", href: "/app/lawyer/person-entity-roles", "Person ↔ entity roles" } " · "
                                    a { class: "link", href: "/app/lawyer/relationship-logs", "Relationship logs" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn digest(measures: &Measures) -> Element {
    rsx! {
        if !measures.finances.is_empty() {
            div { class: "card",
                div { class: "card-head", h2 { "Profit Digest" } span { class: "sub", "Each firm’s projected cash and outcome calibration" } }
                for (id, summary) in &measures.finances {
                    dl { class: "facts",
                        dt { "Firm" } dd { b { "{summary.name}" } }
                        dt { "Expected cash" } dd { if let Some(cash) = &summary.cash { "{cash}" } else { span { class: "muted", "Unavailable" } } }
                        dt { "Resolved matters scored" } dd { if let Some(scored) = summary.scored { "{scored}" } else { span { class: "muted", "Unavailable" } } }
                    }
                    div { class: "card-body", style: "padding-top:0",
                        a { class: "link", href: "{crate::firm_show::FIRM_SHOW_PATH}/{id}/finances", "{summary.name} finances" }
                    }
                }
            }
        }
    }
}

fn reports_body(view: &Report) -> Element {
    let m = &view.measures;
    let ranges = [
        ("month", "Month"),
        ("quarter", "Quarter"),
        ("year", "6 months"),
    ]
    .map(|(key, label)| (key, label, range_href(view.firm, key)));
    let since = m
        .start
        .map(|start| format!("Since {}", start.format("%b %-d, %Y")))
        .unwrap_or_default();
    rsx! {
        div { class: "page-head",
            div {
                h1 { "Reports" }
                p { "Realization, collection, effective rates, aging and net by matter, over your matters. {since}." }
            }
            div { class: "actions",
                div { class: "seg",
                    for (key, label, href) in ranges {
                        a { class: if view.range == key { "on" } else { "" }, href: "{href}", "{label}" }
                    }
                }
            }
        }
        {stats(m)}
        div { class: "two",
            div { class: "stack",
                {profitability("Profitability by matter", "Matter", &m.matters, &m.firm)}
                {attorneys(&m.attorneys)}
                {aging(m)}
            }
            div { class: "stack",
                {profitability("By practice area", "Practice area", &m.practices, &m.firm)}
                {pipeline(&view.pipeline)}
                {conflicts(view)}
                {digest(m)}
            }
        }
    }
}

#[component]
pub fn Reports() -> Element {
    let resource = use_server_future(load_report)?;
    let result = resource.read();
    let Some(Ok(view)) = result.as_ref() else {
        return rsx! { main { h1 { "Reports" } p { role: "alert", "Reports could not be loaded." } } };
    };
    rsx! {
        document::Title { "Reports · Navigator" }
        crate::redesign::Shell {
            destinations: view.shell.counts.destinations(view.role, view.firm, true),
            active: "Reports",
            logo: view.logo.clone(),
            person: view.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: view.shell.firms.clone(), selected: view.firm, path: PATH.into() },
            alerts: view.shell.counts.overdue(),
            {reports_body(view)}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The figures read realization against what was resolved, collection against what was invoiced, and the
    /// effective rate as cash over billable hours; a matter that lost money shows its net in red (Waleed,
    /// 2026-12-05).
    #[test]
    fn the_figures_are_financial() {
        let row = FinRow {
            label: "Cruller v. Prine".into(),
            href: Some("/app/projects/sample-litigation/billing".into()),
            billable_minutes: 180,
            worked: 60_000,
            billed: 30_000,
            written_off: 10_000,
            invoiced: 30_000,
            collected: 20_000,
            cash: 24_000,
            unbilled_costs: 30_000,
            ..FinRow::default()
        };
        assert_eq!(row.realization(), Some(75));
        assert_eq!(row.collection(), Some(67));
        assert_eq!(row.effective_rate(), Some(8_000));
        assert_eq!(row.net(), -6_000);
        let measures = Measures {
            firm: row.clone(),
            matters: vec![row],
            receivables: [10_000, 0, 0, 6_000],
            ..Measures::default()
        };
        let html = dioxus_ssr::render_element(stats(&measures));
        for figure in ["75%", "67%", "$80 / hr", "$160", "$60 over 90 days"] {
            assert!(html.contains(figure), "{figure} in {html}");
        }
        let html = dioxus_ssr::render_element(profitability(
            "Profitability by matter",
            "Matter",
            &measures.matters,
            &measures.firm,
        ));
        assert!(html.contains(r#"href="/app/projects/sample-litigation/billing""#));
        assert!(html.contains("r num bad"), "{html}");
        assert!(!html.contains("Deadlines"));
    }

    #[test]
    fn percent_and_rate_divide_safely() {
        assert_eq!(percent(90, 100), Some(90));
        assert_eq!(percent(2, 3), Some(67));
        assert_eq!(percent(1, 0), None);
        assert_eq!(per_hour(30_000, 90), Some(20_000));
        assert_eq!(per_hour(1, 0), None);
    }

    #[test]
    #[cfg(feature = "server")]
    fn practice_areas_read_as_words() {
        let label = |name: &str, category: &str| store::project_labels::Label {
            id: uuid::Uuid::nil(),
            key: name.to_lowercase(),
            name: name.into(),
            category: category.into(),
            retired_at: None,
        };
        assert_eq!(
            practice_area(
                &[
                    label("Family", "Practice area"),
                    label("Urgent", "Priority")
                ],
                Some("nv/estate/1")
            ),
            "Family",
            "a practice-area label wins over the Kit"
        );
        assert_eq!(
            practice_area(&[label("Litigation", "Type")], None),
            "Litigation"
        );
        assert_eq!(practice_area(&[], Some("nv/family-law/1")), "Family law");
        assert_eq!(
            practice_area(&[], Some("ca/estate_planning/2")),
            "Estate planning"
        );
        assert_eq!(practice_area(&[], None), "No practice area");
        assert_eq!(practice_area(&[], Some("nv//1")), "No practice area");
    }

    #[test]
    fn digest_links_only_to_available_firm_finances() {
        let mut measures = Measures::default();
        let html = dioxus_ssr::render_element(digest(&measures));
        assert!(!html.contains("/finances"));
        measures.finances.insert(
            "sample".into(),
            ProfitSummary {
                name: "Example Firm".into(),
                cash: Some("$450".into()),
                scored: Some(2),
                unanswered: None,
            },
        );
        let html = dioxus_ssr::render_element(digest(&measures));
        assert!(html.contains("$450"));
        assert!(html.contains(r#"href="/app/admin/firms/sample/finances""#));
    }

    fn report(range: &str, conflict_query: &str) -> Report {
        Report {
            shell: crate::inbox::InboxShell::default(),
            role: crate::people::ViewerRole::default(),
            logo: None,
            firm: None,
            today: NaiveDate::from_ymd_opt(2026, 12, 1).expect("date"),
            range: range.into(),
            measures: Measures::default(),
            pipeline: crate::projected_cash::PipelineCardView::default(),
            conflicts: Vec::new(),
            conflict_query: conflict_query.into(),
            conflict_hits: Vec::new(),
        }
    }

    #[test]
    fn an_empty_report_says_what_is_missing_in_each_card() {
        let html = dioxus_ssr::render_element(reports_body(&report("quarter", "")));
        for text in [
            "No time in this range.",
            "No open contingent matters.",
            "Searches the names on your matters.",
            "No conflict findings across your matters.",
            "Unbilled work",
            "Receivables",
            r#"href="/app/lawyer/reports?range=year""#,
        ] {
            assert!(html.contains(text), "{text} in {html}");
        }
        assert!(html.contains(r#"class="on" href="/app/lawyer/reports?range=quarter""#));
        let html = dioxus_ssr::render_element(reports_body(&Report {
            pipeline: crate::projected_cash::PipelineCardView {
                unavailable: true,
                ..Default::default()
            },
            ..report("quarter", "ex")
        }));
        assert!(html.contains("The pipeline could not be loaded."), "{html}");
        assert!(
            html.contains("No one by that name on your matters."),
            "{html}"
        );
    }

    #[test]
    fn a_full_report_lists_attorneys_pipeline_hits_and_findings_within_the_firm() {
        let firm = uuid::Uuid::from_u128(7);
        let attorney = FinRow {
            label: "Lawyer One".into(),
            billable_minutes: 90,
            worked: 30_000,
            billed: 20_000,
            ..FinRow::default()
        };
        let view = Report {
            firm: Some(firm),
            measures: Measures {
                start: NaiveDate::from_ymd_opt(2026, 6, 1),
                attorneys: vec![attorney],
                ..Measures::default()
            },
            pipeline: crate::projected_cash::PipelineCardView {
                expected_net: "$9,000".into(),
                costs_at_risk: "$500".into(),
                matters: vec![
                    crate::projected_cash::PipelineRowView {
                        code: "sample-litigation".into(),
                        name: "Sample".into(),
                        source: "Lawyer estimate".into(),
                        expected_value: Some("$9,000".into()),
                        range: Some("$1,000 to $12,000".into()),
                        stale: true,
                    },
                    crate::projected_cash::PipelineRowView {
                        code: "sample-estate".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            conflicts: vec![
                crate::lawyer_dashboard::ConflictFindingView {
                    severity: "Block".into(),
                    counterparty: "Example Corp".into(),
                    explanation: "Adverse to a current client.".into(),
                    confidence_pct: 90,
                },
                crate::lawyer_dashboard::ConflictFindingView {
                    severity: "Review".into(),
                    counterparty: "Example LLC".into(),
                    explanation: "Disclosure on file.".into(),
                    confidence_pct: 40,
                },
            ],
            conflict_hits: vec![ConflictHit {
                name: "Example Contact".into(),
                role: "Witness".into(),
                side: "other-side".into(),
                code: "sample-litigation".into(),
            }],
            ..report("year", "example")
        };
        let html = dioxus_ssr::render_element(reports_body(&view));
        for text in [
            "Since Jun 1, 2026",
            "Lawyer One",
            "Stale",
            "No odds yet",
            "$1,000 to $12,000",
            "Total · costs at risk $500",
            "Example Contact",
            "tag red",
            "Adverse to a current client.",
            "40% confidence",
            &format!(r#"name="firm" value="{firm}""#),
            &format!(r#"href="/app/lawyer/reports?range=month&#38;firm={firm}""#),
        ] {
            assert!(html.contains(text), "{text} in {html}");
        }
    }

    #[cfg(feature = "server")]
    #[test]
    fn each_range_covers_its_weeks_and_rows_add_up() {
        assert_eq!(
            ["month", "quarter", "year", "other"].map(weeks),
            [5, 13, 26, 13]
        );
        let one = FinRow {
            billable_minutes: 60,
            other_minutes: 30,
            worked: 100,
            billed: 90,
            written_off: 10,
            unbilled: 5,
            invoiced: 80,
            collected: 70,
            cash: 60,
            unbilled_costs: 4,
            ..FinRow::default()
        };
        let mut total = one.clone();
        total.add(&one);
        assert_eq!(
            (
                total.billable_minutes,
                total.other_minutes,
                total.worked,
                total.cash
            ),
            (120, 60, 200, 120)
        );
        assert_eq!(
            (
                total.billed,
                total.written_off,
                total.unbilled,
                total.invoiced
            ),
            (180, 20, 10, 160)
        );
        assert_eq!((total.collected, total.unbilled_costs), (140, 8));
    }

    #[test]
    fn aging_bars_scale_to_the_largest_bucket() {
        let html = dioxus_ssr::render_element(money_bars(&[40_000, 20_000, 0, 0]));
        assert!(html.contains("width:100%"), "{html}");
        assert!(html.contains("width:50%"), "{html}");
        assert!(html.contains("Over 90 days"));
        assert!(html.contains("$400"));
    }

    /// An Owner's report carries each of their Firms' profit summary with the questions waiting on them; an Admin's
    /// carries the summary alone, and a Lawyer's carries none. The conflicts check finds a contact by part of a name.
    #[cfg(feature = "server")]
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One seeded matter, read through each view.
    async fn the_report_reads_profit_summaries_by_role_and_finds_a_contact_by_name() {
        use crate::people::ViewerRole;
        use crate::workspace_agenda::server_harness::serve;
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "reports-read").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Reports matter").await;
            store::projects::designate_dri(
                &db,
                matter.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let client = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Sample Contact",
                    "sample.contact@example.com",
                    store::persons::Role::Client,
                ),
            )
            .await
            .unwrap();
            store::projects::designate_dri(
                &db,
                matter.id,
                client.id,
                store::projects::DriSide::Client,
            )
            .await
            .unwrap();
            let needle = "SAMPLE";
            let query = format!("range=year&conflict={needle}");
            let owner = Box::pin(serve(
                ViewerRole::Owner,
                Some(lawyer),
                &query,
                db.clone(),
                load_scoped_report(),
            ))
            .await
            .unwrap();
            assert_eq!(owner.range, "year");
            assert_eq!(owner.conflict_query, needle);
            assert_eq!(owner.conflict_hits.len(), 1);
            assert_eq!(owner.conflict_hits[0].name, "Sample Contact");
            assert_eq!(owner.conflict_hits[0].code, matter.code);
            let summary = &owner.measures.finances[&firm.to_string()];
            assert!(!summary.name.is_empty());
            assert_eq!(summary.unanswered, Some(0));

            let admin = Box::pin(serve(
                ViewerRole::Admin,
                Some(lawyer),
                "range=month",
                db.clone(),
                load_scoped_report(),
            ))
            .await
            .unwrap();
            assert_eq!(admin.range, "month");
            assert!(admin.conflict_hits.is_empty());
            assert_eq!(admin.measures.finances[&firm.to_string()].unanswered, None);

            let plain = Box::pin(serve(
                ViewerRole::Lawyer,
                Some(lawyer),
                "",
                db.clone(),
                load_scoped_report(),
            ))
            .await
            .unwrap();
            assert_eq!(plain.range, "quarter");
            assert!(plain.measures.finances.is_empty());

            // Two matters and two timekeepers read highest first.
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let busier = seed_project_on_firm(&db, Some(firm), "Busier matter").await;
            store::projects::designate_dri(
                &db,
                busier.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let colleague = store::test_support::dri_person(&db).await;
            store::projects::add_participation(&db, busier.id, colleague, "lawyer")
                .await
                .unwrap();
            for (project, attorney, minutes) in [(&matter, lawyer, 60), (&busier, colleague, 180)] {
                store::time_entries::create(
                    &pg,
                    project.id,
                    lawyer,
                    &store::time_entries::NewTimeEntry {
                        attorney_id: attorney,
                        performed_on: chrono::Utc::now().date_naive(),
                        minutes,
                        description: "Synthetic work".into(),
                        activity: None,
                        billable: true,
                        rate_cents_per_hour: 20_000,
                        source: store::time_entries::TimeEntrySource::Manual,
                    },
                )
                .await
                .unwrap();
            }
            let ranked = Box::pin(serve(
                ViewerRole::Admin,
                Some(lawyer),
                "",
                db.clone(),
                load_scoped_report(),
            ))
            .await
            .unwrap()
            .measures;
            let worked: Vec<_> = ranked.attorneys.iter().map(|row| row.worked).collect();
            assert_eq!(worked, [60_000, 20_000]);
            assert_eq!(ranked.matters.len(), 2);

            // Time stays on the report after its timekeeper is deleted, and a firm deleted meanwhile is left out.
            for (before, gone) in [
                (
                    "FROM person WHERE id",
                    format!("DELETE FROM person WHERE id = '{colleague}'"),
                ),
                (
                    "FROM firm WHERE id=$1",
                    format!("DELETE FROM firm WHERE id = '{firm}'"),
                ),
            ] {
                let gone = format!(
                    "SET session_replication_role = replica; {gone}; \
                     SET session_replication_role = DEFAULT"
                );
                let absent = store::faulty_postgres::refused_after_interleaving(
                    &pg,
                    before,
                    &gone,
                    &mut |db, _| {
                        let projects = [matter.clone(), busier.clone()];
                        Box::pin(async move {
                            let role = ViewerRole::Owner;
                            let read = load(&db, &projects, role, Some(lawyer), 4).await.unwrap();
                            let unknown = |row: &FinRow| row.label == "Unknown timekeeper";
                            read.finances.is_empty() || read.attorneys.iter().any(unknown)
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
