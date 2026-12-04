//! The Reports page in the prototype's layout (`guieb-shook/navigator/v1/pages-reports.js`): the figures that sat on
//! the lawyer workbench and the firm pages, over the same participating matters that supply the workbench.
//!
//! - **Counts:** deadlines met on time in the chosen range, open deadlines with how many are overdue, active matters,
//!   court dates ahead, and the expected fees from the Contingency Pipeline.
//! - **Charts:** deadlines completed per week, open deadlines by attorney, active matters by Case Stage, and practice
//!   areas, each a single teal series with its values labelled.
//! - **Contingency Pipeline**, the **conflicts check** (a name searched across every client and contact on the
//!   viewer's matters, with the conflict graph's own findings beneath), the **Profit Digest** and **today's Daily
//!   Alert**.
use std::collections::BTreeMap;

use chrono::{Datelike, Days, NaiveDate};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::redesign::ic;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Measures {
    stages: BTreeMap<String, usize>,
    practices: BTreeMap<String, usize>,
    owners: BTreeMap<String, usize>,
    /// Completions keyed by ISO week, as `2026 W48`.
    completed: BTreeMap<String, usize>,
    finances: BTreeMap<String, ProfitSummary>,
    open: usize,
    hearings_ahead: usize,
    /// Completed by the due time, and completed in all, within the range.
    on_time: (usize, usize),
    /// The overdue deadlines, oldest first: title, matter code, due day and owner.
    overdue: Vec<(String, String, NaiveDate, String)>,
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
    use std::collections::BTreeSet;
    let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
    let codes: BTreeMap<_, _> = projects.iter().map(|p| (p.id, p.code.clone())).collect();
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(server_error)?;
    let stages = store::case_stages::board_stages(&pg, &ids)
        .await
        .map_err(server_error)?;
    let mut deadlines = store::project_deadlines::list_for_projects(&ids)
        .await
        .map_err(server_error)?;
    deadlines.retain(|deadline| deadline.status == store::project_deadlines::STATUS_OPEN);
    let owners = deadlines
        .iter()
        .filter_map(|d| d.owner_person_id)
        .collect::<BTreeSet<_>>();
    let names: BTreeMap<_, _> =
        store::persons::find_by_ids(db, &owners.into_iter().collect::<Vec<_>>())
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
    let mut result = Measures::default();
    for project in projects.iter().filter(|p| p.status == "open") {
        let stage = stages
            .get(&project.code)
            .map_or("No Case Stage", String::as_str);
        *result.stages.entry(stage.to_string()).or_default() += 1;
        let practice = project
            .kit_version
            .as_deref()
            .and_then(|kit| kit.split('/').nth(1))
            .unwrap_or("Unspecified");
        *result.practices.entry(practice.to_string()).or_default() += 1;
    }
    let now = chrono::Utc::now();
    for deadline in deadlines {
        let (day, overdue) = crate::workspace_agenda::deadline_timing(&deadline.due_at, None, now)?;
        let owner = deadline
            .owner_person_id
            .and_then(|id| names.get(&id))
            .map_or("Unassigned", String::as_str);
        *result.owners.entry(owner.to_string()).or_default() += 1;
        result.open += 1;
        if !overdue && matches!(deadline.category.as_deref(), Some("hearing" | "trial_day")) {
            result.hearings_ahead += 1;
        }
        if overdue {
            result.overdue.push((
                deadline
                    .title
                    .clone()
                    .unwrap_or_else(|| deadline.authority.clone()),
                codes.get(&deadline.project_id).cloned().unwrap_or_default(),
                day,
                owner.to_string(),
            ));
        }
    }
    result.overdue.sort_by_key(|o| o.2);
    for (week, count) in store::project_deadlines::completion_weeks(&pg, &ids)
        .await
        .map_err(server_error)?
    {
        result.completed.insert(
            week.unwrap_or_else(|| "Completion date unknown".into()),
            usize::try_from(count).map_err(server_error)?,
        );
    }
    let since = now - chrono::Duration::days(i64::try_from(weeks * 7).unwrap_or(91));
    let (on_time, total) = store::project_deadlines::completed_on_time(&pg, &ids, since)
        .await
        .map_err(server_error)?;
    result.on_time = (
        usize::try_from(on_time).unwrap_or_default(),
        usize::try_from(total).unwrap_or_default(),
    );
    result.finances = profit_summaries(db, &pg, projects, role, actor).await?;
    Ok(result)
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

/// The prototype's `hbars`: one row per label, a bar against the largest value, and the value at the end.
fn hbars(rows: &[(String, usize)], unit: &str) -> Element {
    if rows.is_empty() {
        return rsx! { div { class: "small muted", "No matching records." } };
    }
    let max = rows.iter().map(|r| r.1).max().unwrap_or(1).max(1);
    rsx! {
        div { class: "hbars",
            for (label, value) in rows {
                div { class: "hb-row",
                    div { class: "hb-label", title: "{label}", "{label}" }
                    div { class: "hb-track",
                        div { class: "hb-bar", style: "width:{value * 100 / max}%", title: "{label}: {value} {unit}", "data-tip": "{label}: {value} {unit}" }
                    }
                    div { class: "hb-v", "{value}" }
                }
            }
        }
    }
}

/// The prototype's `columns`: a weekly series against a grid rounded up to a multiple of four.
fn columns(series: &[(String, usize)], unit: &str) -> Element {
    let max = series.iter().map(|s| s.1).max().unwrap_or(0).max(1);
    let top = max.div_ceil(4) * 4;
    let last = series.len().saturating_sub(1);
    rsx! {
        div { class: "vc",
            div { class: "vc-plot",
                for g in [0, top / 2, top] {
                    div { class: "vc-grid", style: "bottom:{g * 100 / top}%", span { "{g}" } }
                }
                for (i, (label, value)) in series.iter().enumerate() {
                    div { class: "vc-col",
                        div { class: if i == last { "vc-bar cur" } else { "vc-bar" }, style: "height:{value * 100 / top}%",
                            title: "{label}: {value} {unit}", "data-tip": "{label}: {value} {unit}" }
                    }
                }
            }
            div { class: "vc-x",
                for (i, (label, _)) in series.iter().enumerate() {
                    span { if i % 2 == 0 || i == last { "{label}" } }
                }
            }
        }
    }
}

/// The last `weeks` weeks, oldest first, each labelled by its Monday and counted from the ISO-week keys.
fn weekly(
    completed: &BTreeMap<String, usize>,
    today: NaiveDate,
    weeks: u64,
) -> Vec<(String, usize)> {
    let monday = today - Days::new(u64::from(today.weekday().num_days_from_monday()));
    (0..weeks)
        .rev()
        .map(|k| {
            let start = monday - Days::new(7 * k);
            let iso = start.iso_week();
            let key = format!("{} W{:02}", iso.year(), iso.week());
            (
                start.format("%b %-d").to_string(),
                completed.get(&key).copied().unwrap_or(0),
            )
        })
        .collect()
}

fn sorted(map: &BTreeMap<String, usize>) -> Vec<(String, usize)> {
    let mut rows: Vec<_> = map.iter().map(|(k, v)| (k.clone(), *v)).collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    rows
}

fn range_href(firm: Option<uuid::Uuid>, range: &str) -> String {
    match firm {
        Some(firm) => format!("{PATH}?range={range}&firm={firm}"),
        None => format!("{PATH}?range={range}"),
    }
}

fn stats(view: &Report) -> Element {
    let m = &view.measures;
    let (on_time, total) = m.on_time;
    rsx! {
        div { class: "stats",
            div { class: "card stat", span { class: "label", "Deadlines met on time" }
                if total == 0 { span { class: "v", "—" } } else { span { class: "v", "{on_time * 1000 / total / 10}.{on_time * 1000 / total % 10}%" } }
                span { class: "s", "{on_time} of {total} completed in range" }
            }
            div { class: "card stat", span { class: "label", "Open deadlines" } span { class: "v", "{m.open}" }
                span { class: if m.overdue.is_empty() { "s" } else { "s bad" }, "{m.overdue.len()} overdue now" }
            }
            div { class: "card stat", span { class: "label", "Active matters" } span { class: "v", "{m.stages.values().sum::<usize>()}" }
                span { class: "s", "Your matters" }
            }
            div { class: "card stat", span { class: "label", "Court dates ahead" } span { class: "v", "{m.hearings_ahead}" }
                span { class: "s", "Hearings and trial days" }
            }
            div { class: "card stat", span { class: "label", "Expected contingency fees" }
                span { class: "v", if view.pipeline.unavailable { "—" } else { "{view.pipeline.expected_fees}" } }
                span { class: "s", "Contingency Pipeline" }
            }
        }
    }
}

fn pipeline(view: &crate::projected_cash::PipelineCardView) -> Element {
    rsx! {
        div { class: "card table-wrap",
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

fn daily_alert(measures: &Measures) -> Element {
    rsx! {
        div { class: "card",
            div { class: "card-head", h2 { "Today’s Daily Alert" } span { class: "sub", "What has slipped, as the weekday alert reports it" } }
            ul { class: "feed",
                for (title, code, day, owner) in measures.overdue.iter().take(4) {
                    li {
                        span { class: "ic", style: "color:var(--red)", {ic("flag")} }
                        div { "{title}" div { class: "meta", "{code} · overdue since {day.format(\"%b %-d\")} · {owner}" } }
                    }
                }
                if measures.overdue.is_empty() {
                    li { span { class: "ic", {ic("check")} } div { "Nothing missed." } }
                }
                for summary in measures.finances.values() {
                    if let Some(count) = summary.unanswered {
                        li { span { class: "ic", {ic("inbox")} }
                            div { "{count} conversations awaiting a reply for one business day" div { class: "meta", "{summary.name} · Inbox" } } }
                    }
                }
            }
        }
    }
}

fn reports_body(view: &Report) -> Element {
    let m = &view.measures;
    let series = weekly(&m.completed, view.today, weeks(&view.range));
    let owners = sorted(&m.owners);
    let stages = sorted(&m.stages);
    let practices = sorted(&m.practices);
    let ranges = [
        ("month", "Month"),
        ("quarter", "Quarter"),
        ("year", "6 months"),
    ]
    .map(|(key, label)| (key, label, range_href(view.firm, key)));
    rsx! {
        div { class: "page-head",
            div {
                h1 { "Reports" }
                p { "Deadlines, workload, conflicts, the Contingency Pipeline and the Profit Digest, in one place." }
            }
            div { class: "actions",
                div { class: "seg",
                    for (key, label, href) in ranges {
                        a { class: if view.range == key { "on" } else { "" }, href: "{href}", "{label}" }
                    }
                }
            }
        }
        {stats(view)}
        div { class: "two",
            div { class: "stack",
                div { class: "card",
                    div { class: "card-head", h2 { "Deadlines completed per week" } span { class: "sub", "Your matters" } }
                    div { class: "card-body", {columns(&series, "completed")} }
                }
                div { class: "rep-grid",
                    div { class: "card", div { class: "card-head", h2 { "Open deadlines by attorney" } } div { class: "card-body", {hbars(&owners, "open deadlines")} } }
                    div { class: "card", div { class: "card-head", h2 { "Active matters by Case Stage" } } div { class: "card-body", {hbars(&stages, "matters")} } }
                }
                {pipeline(&view.pipeline)}
            }
            div { class: "stack",
                {conflicts(view)}
                {digest(m)}
                div { class: "card", div { class: "card-head", h2 { "Practice areas" } span { class: "sub", "Active matters" } } div { class: "card-body", {hbars(&practices, "matters")} } }
                {daily_alert(m)}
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

    #[test]
    fn the_week_series_reads_the_iso_week_keys_and_ends_this_week() {
        let mut completed = BTreeMap::new();
        completed.insert("2026 W49".to_string(), 3);
        completed.insert("2026 W47".to_string(), 2);
        let today = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        let series = weekly(&completed, today, 5);
        assert_eq!(series.len(), 5);
        assert_eq!(series[4], ("Nov 30".to_string(), 3));
        assert_eq!(series[2], ("Nov 16".to_string(), 2));
        assert_eq!(series[3].1, 0);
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

    #[test]
    fn bars_scale_to_the_largest_value() {
        let html =
            dioxus_ssr::render_element(hbars(&[("A".into(), 4), ("B".into(), 2)], "matters"));
        assert!(html.contains("width:100%"), "{html}");
        assert!(html.contains("width:50%"), "{html}");
    }
}
