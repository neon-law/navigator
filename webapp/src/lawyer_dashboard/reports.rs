//! Aggregate the same participating matters that supply the workbench's pipeline.
use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Measures {
    stages: BTreeMap<String, usize>,
    practices: BTreeMap<String, usize>,
    owners: BTreeMap<String, usize>,
    completed: BTreeMap<String, usize>,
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

#[derive(Clone, Serialize, Deserialize)]
struct Report {
    counts: crate::workspace_agenda::Counts,
    role: crate::people::ViewerRole,
    firm: Option<uuid::Uuid>,
    firms: Vec<(uuid::Uuid, String)>,
    measures: Measures,
    pipeline: crate::projected_cash::PipelineCardView,
    conflicts: Vec<super::ConflictFindingView>,
}

#[server]
async fn load_report() -> Result<Report, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(load_scoped_report())).await
}

#[cfg(feature = "server")]
async fn load_scoped_report() -> Result<Report, ServerFnError> {
    let db = consume_context::<store::application_store::ApplicationStore>();
    let scope = crate::workspace_agenda::project_scope(&db).await?;
    let actor = crate::admin_listing::injected_person_id().await;
    let (measures, pipeline, conflicts) = tokio::join!(
        load(&db, &scope.projects, scope.role, actor),
        crate::projected_cash::derive::load_pipeline(&db, actor, &scope.projects),
        super::conflict_findings_for_projects(&db, &scope.projects),
    );
    let (measures, counts) = measures?;
    Ok(Report {
        counts,
        role: scope.role,
        firm: scope.firm,
        firms: scope.firms,
        measures,
        pipeline,
        conflicts: conflicts?,
    })
}

#[component]
pub fn Reports() -> Element {
    let resource = use_server_future(load_report)?;
    let result = resource.read();
    let Some(Ok(view)) = result.as_ref() else {
        return rsx! { main { h1 { "Reports" } p {role:"alert","Reports could not be loaded."} } };
    };
    rsx! {
        document::Title { "Reports · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        crate::components::AppNavbar {main_id:"workspace-main", destinations:view.counts.destinations(view.role,view.firm,true)}
        main {id:"workspace-main",tabindex:"-1", class: "workspace-agenda nav-theme",
            h1 {"Reports"}
            form {method:"get", aria_label:"Report filters",
                label {"Firm" select {class: "nav-input",name:"firm",option {value:"","All my Firms"}
                    for (id,name) in &view.firms { option { value:"{id}",selected:view.firm==Some(*id),"{name}"} }
                }}
                button {class: "nav-btn nav-btn--secondary","Apply"}
            }
            {sections(&view.measures)}
            crate::projected_cash::PipelineCard {view:view.pipeline.clone()}
            super::ConflictsSection {findings:view.conflicts.clone()}
        }
    }
}

#[cfg(feature = "server")]
async fn load(
    db: &store::application_store::ApplicationStore,
    projects: &[store::projects::Project],
    role: crate::people::ViewerRole,
    actor: Option<uuid::Uuid>,
) -> Result<(Measures, crate::workspace_agenda::Counts), ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use std::collections::BTreeSet;
    let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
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
    let mut overdue = 0;
    for deadline in deadlines {
        overdue +=
            usize::from(crate::workspace_agenda::deadline_timing(&deadline.due_at, None, now)?.1);
        let owner = deadline
            .owner_person_id
            .and_then(|id| names.get(&id))
            .map_or("Unassigned", String::as_str);
        *result.owners.entry(owner.to_string()).or_default() += 1;
    }
    for (week, count) in store::project_deadlines::completion_weeks(&pg, &ids)
        .await
        .map_err(server_error)?
    {
        result.completed.insert(
            week.unwrap_or_else(|| "Completion date unknown".into()),
            usize::try_from(count).map_err(server_error)?,
        );
    }
    result.finances = profit_summaries(db, &pg, projects, role, actor).await?;
    Ok((
        result,
        crate::workspace_agenda::workspace_counts_with_overdue(&ids, overdue).await?,
    ))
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

fn sections(measures: &Measures) -> Element {
    rsx! {
        for (heading, rows) in [
            ("Open deadlines by owner", &measures.owners),
            ("Deadlines completed per week", &measures.completed),
            ("Open matters by Case Stage", &measures.stages),
            ("Practice areas of open matters", &measures.practices),
        ] {
            section { class: "workspace-card", h2 { "{heading}" }
                if rows.is_empty() { p { "No matching records." } }
                else { dl { for (label, count) in rows { div { dt { "{label}" } dd { "{count}" } } } } }
            }
        }
        if !measures.finances.is_empty() {
            if measures.finances.values().any(|summary| summary.unanswered.is_some()) {
                section { class: "workspace-card", h2 { "Today’s Daily Alert" }
                    for summary in measures.finances.values() {
                        if let Some(count) = summary.unanswered { p { "{summary.name}: {count} conversations awaiting a reply for one business day." } }
                    }
                }
            }
            section { class: "workspace-card", h2 { "Profit Digest" }
                p { "View each Firm’s projected contingency cash and outcome calibration." }
                ul { for (id, summary) in &measures.finances {
                    li { a { href: "{crate::firm_show::FIRM_SHOW_PATH}/{id}/finances", "{summary.name} finances" }
                        if let Some(cash) = &summary.cash { p { "Expected cash: {cash}" } } else { p { "Expected cash unavailable." } }
                        if let Some(scored) = summary.scored { p { "Resolved matters scored: {scored}" } } else { p { "Outcome calibration unavailable." } } }
                } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_render_recorded_counts_and_only_available_firm_finance_links() {
        let mut measures = Measures::default();
        measures.owners.insert("Unassigned".into(), 3);
        let html = dioxus_ssr::render_element(sections(&measures));
        assert!(html.contains("<dt>Unassigned</dt><dd>3</dd>"));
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
        let html = dioxus_ssr::render_element(sections(&measures));
        assert!(html.contains("Expected cash: $450"));
        assert!(html.contains(r#"href="/app/admin/firms/sample/finances""#));
    }
}
