//! The blank government-forms index as a Dioxus component (#956 Phase 4).
//!
//! The successor to the `views::pages::portal::forms` read view. It lists
//! every vendored form from the `forms` registry: the exact canonical bytes the
//! workflows fill, downloadable as blanks.
//!
//! The registry is not a database query — it is `Arc<Vec<forms::FormMeta>>` on
//! `portal`'s router state, which `webapp` cannot see and must not depend on.
//! So `portal` shapes it into [`GovFormRows`] and injects that as a wasm-safe
//! request extension, the same seam `PersonId` uses. The
//! download route (`/app/forms/{code}.pdf`) is untouched and still Axum-side.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;

/// The Forms page.
pub const PATH: &str = "/app/forms";

/// One vendored form as the index renders it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovFormRow {
    pub code: String,
    pub title: String,
    pub jurisdiction: String,
    pub origin_url: String,
}

/// Request-extension carrier for the registry rows, injected by `portal`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GovFormRows(pub Vec<GovFormRow>);

/// The rendered index: the rows, the filters, and the shell around them.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct GovFormsView {
    pub rows: Vec<GovFormRow>,
    pub role: ViewerRole,
    #[serde(default)]
    shell: crate::inbox::InboxShell,
    #[serde(default)]
    logo: Option<crate::components::AppLogo>,
    /// The jurisdiction chosen, empty for all.
    #[serde(default)]
    jurisdiction: String,
    #[serde(default)]
    term: String,
    /// `notations` (a lawyer's default) or `blank`.
    #[serde(default)]
    view: String,
    /// Every template on the viewer's matters, for the Notations view; empty for a client.
    #[serde(default)]
    templates: Vec<TemplateRow>,
}

/// One notation template as the Forms page lists it: what it is, where it comes from, the blank it fills, and where it
/// is in use.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default, Debug)]
pub struct TemplateRow {
    pub code: String,
    pub title: String,
    /// "Shared catalog", "Firm Library" or the matter code it belongs to.
    pub source: String,
    /// The government form it fills, by registry code.
    pub form_code: Option<String>,
    pub kind: Option<String>,
    /// The matters with a run of it.
    pub matters: Vec<String>,
    /// The newest run: its matter, its state and the day it started.
    pub latest: Option<(String, String, String)>,
}

/// Read the injected registry rows, the viewer tier and the filters for the current request.
#[server]
pub async fn list_gov_forms() -> Result<GovFormsView, ServerFnError> {
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Query {
        j: Option<String>,
        q: Option<String>,
        v: Option<String>,
    }
    let GovFormRows(rows) = FullstackContext::extract::<axum::Extension<GovFormRows>, _>()
        .await
        .map(|axum::Extension(rows)| rows)
        .unwrap_or_default();

    let role = FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();

    let query = FullstackContext::extract::<axum::extract::Query<Query>, _>()
        .await
        .map_or(
            Query {
                j: None,
                q: None,
                v: None,
            },
            |axum::extract::Query(q)| q,
        );

    Ok(GovFormsView {
        // The shell's person and counts read the application database, which this route reaches only through the
        // request's own store.
        shell: crate::server_store::with_request_store(async {
            Ok(crate::inbox::inbox_shell(role).await)
        })
        .await
        .unwrap_or_default(),
        logo: crate::app_chrome::app_logo_from_context().await,
        rows,
        role,
        view: if role.is_lawyer_tier() && query.v.as_deref() != Some("blank") {
            "notations".into()
        } else {
            "blank".into()
        },
        templates: if role.is_lawyer_tier() {
            crate::server_store::with_request_store(template_rows()).await?
        } else {
            Vec::new()
        },
        jurisdiction: query.j.unwrap_or_default(),
        term: query.q.unwrap_or_default().trim().to_string(),
    })
}

/// Every current template the viewer's matters can use (the shared catalog, each Firm's library and each matter's
/// own), with the runs of it on those matters.
#[cfg(feature = "server")]
pub(crate) async fn template_rows() -> Result<Vec<TemplateRow>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use std::collections::{BTreeMap, BTreeSet};
    let db = consume_context::<store::application_store::ApplicationStore>();
    let scope = crate::workspace_agenda::project_scope(&db).await?;
    let codes: BTreeMap<_, _> = scope
        .projects
        .iter()
        .map(|p| (p.id, p.code.clone()))
        .collect();
    let mut rows: BTreeMap<String, TemplateRow> = BTreeMap::new();
    let mut add = |template: &store::templates::Template, source: String| {
        rows.entry(template.code.clone())
            .or_insert_with(|| TemplateRow {
                code: template.code.clone(),
                title: template.title.clone(),
                source,
                form_code: template.form_code.clone(),
                kind: template.kind.clone(),
                ..TemplateRow::default()
            });
    };
    for template in store::templates::list_current(&db)
        .await
        .map_err(server_error)?
    {
        if template.project_id.is_none() {
            add(&template, "Shared catalog".into());
        }
    }
    let firms: BTreeSet<_> = scope.projects.iter().filter_map(|p| p.firm_id).collect();
    for firm in firms {
        for template in store::templates::list_for_firm(&db, firm)
            .await
            .map_err(server_error)?
        {
            add(&template, "Firm Library".into());
        }
    }
    for project in &scope.projects {
        for template in store::templates::list_for_project(&db, project.id)
            .await
            .map_err(server_error)?
        {
            add(&template, project.code.clone());
        }
    }
    let ids: Vec<_> = scope.projects.iter().map(|p| p.id).collect();
    let mut runs = store::notations::list_by_projects(&db, &ids)
        .await
        .map_err(server_error)?;
    runs.sort_by_key(|run| run.inserted_at);
    let template_ids: Vec<_> = runs
        .iter()
        .map(|run| run.template_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let run_templates: BTreeMap<_, _> = store::templates::find_by_ids(&db, &template_ids)
        .await
        .map_err(server_error)?
        .into_iter()
        .map(|t| (t.id, t))
        .collect();
    for run in runs {
        let (Some(template), Some(matter)) = (
            run_templates.get(&run.template_id),
            codes.get(&run.project_id),
        ) else {
            continue;
        };
        let row = rows
            .entry(template.code.clone())
            .or_insert_with(|| TemplateRow {
                code: template.code.clone(),
                title: template.title.clone(),
                source: "Earlier version".into(),
                form_code: template.form_code.clone(),
                kind: template.kind.clone(),
                ..TemplateRow::default()
            });
        if !row.matters.contains(matter) {
            row.matters.push(matter.clone());
        }
        row.latest = Some((
            matter.clone(),
            run.state.clone(),
            run.inserted_at.format("%b %-d, %Y").to_string(),
        ));
    }
    let mut rows: Vec<_> = rows.into_values().collect();
    rows.sort_by(|a, b| {
        b.latest
            .is_some()
            .cmp(&a.latest.is_some())
            .then(a.title.cmp(&b.title))
    });
    Ok(rows)
}

/// The site a form was vendored from, as the Source column shows it.
fn source_host(url: &str) -> &str {
    let host = url.split("://").nth(1).unwrap_or(url);
    let host = host.split('/').next().unwrap_or(host);
    host.strip_prefix("www.").unwrap_or(host)
}

fn forms_href(view: &str, jurisdiction: &str, term: &str) -> String {
    let mut query = Vec::new();
    if view == "blank" {
        query.push("v=blank".to_string());
    }
    if !jurisdiction.is_empty() {
        query.push(format!("j={jurisdiction}"));
    }
    if !term.is_empty() {
        query.push(format!("q={}", term.replace(' ', "+")));
    }
    if query.is_empty() {
        PATH.to_string()
    } else {
        format!("{PATH}?{}", query.join("&"))
    }
}

/// The prototype's Forms page (`PAGES.forms` in `pages-admin.js`). Forms are what Navigator calls notations: a
/// lawyer sees every template on their matters, and switches to the blank government forms those templates fill.
fn forms_body(view: &GovFormsView) -> Element {
    let lawyer = view.role.is_lawyer_tier();
    let notations_href = forms_href("notations", "", &view.term);
    let blank_href = forms_href("blank", "", &view.term);
    rsx! {
        div { class: "page-head",
            div {
                h1 { "Forms" }
                p { if lawyer && view.view == "notations" {
                    "The notations your matters use: each fills a matter’s facts into its document or government form, then goes to attorney review and signature."
                } else {
                    "The official government and court forms Navigator fills, each kept exactly as its authority publishes it. Download a blank to see what a filing asks."
                } }
            }
            if lawyer {
                div { class: "actions",
                    div { class: "seg",
                        a { class: if view.view == "notations" { "on" } else { "" }, href: "{notations_href}", "Notations" }
                        a { class: if view.view == "blank" { "on" } else { "" }, href: "{blank_href}", "Blank forms" }
                    }
                }
            }
        }
        if lawyer && view.view == "notations" { {notation_list(view)} } else { {blank_list(view)} }
    }
}

fn search_form(view: &GovFormsView) -> Element {
    rsx! {
        form { method: "get", action: PATH, role: "search",
            if view.view == "blank" { input { r#type: "hidden", name: "v", value: "blank" } }
            if !view.jurisdiction.is_empty() { input { r#type: "hidden", name: "j", value: "{view.jurisdiction}" } }
            input { class: "field search-in", r#type: "search", name: "q", value: "{view.term}", placeholder: "Search forms", "aria-label": "Search forms" }
        }
    }
}

fn notation_list(view: &GovFormsView) -> Element {
    let term = view.term.to_lowercase();
    let rows: Vec<&TemplateRow> = view
        .templates
        .iter()
        .filter(|r| {
            term.is_empty()
                || format!("{} {}", r.code, r.title)
                    .to_lowercase()
                    .contains(&term)
        })
        .collect();
    let in_use = view.templates.iter().filter(|r| r.latest.is_some()).count();
    rsx! {
        div { class: "filters",
            span { class: "small muted", "{view.templates.len()} notations · {in_use} in use on your matters" }
            span { class: "grow" }
            {search_form(view)}
        }
        if rows.is_empty() {
            div { class: "empty", "Nothing matches." }
        } else {
            div { class: "card table-wrap",
                table { class: "table",
                    thead { tr { th { "Notation" } th { class: "hide-sm", "From" } th { class: "hide-sm", "Fills" } th { "Last used" } } }
                    tbody {
                        for row in rows {
                            tr { key: "{row.code}", "data-href": "{crate::notation_show::href(&row.code)}",
                                td { a { class: "link", style: "font-weight:600", href: "{crate::notation_show::href(&row.code)}", "{row.title}" }
                                    div { span { class: "code", "{row.code}" }
                                        if let Some(kind) = &row.kind { " " span { class: "small muted", "{kind}" } } }
                                }
                                td { class: "hide-sm small", "{row.source}" }
                                td { class: "hide-sm",
                                    if let Some(form) = &row.form_code {
                                        a { class: "link small", href: "/app/forms/{form}.pdf", "{form}" }
                                    } else { span { class: "muted small", "Its own document" } }
                                }
                                td {
                                    if let Some((matter, state, day)) = &row.latest {
                                        a { class: "code", href: "/app/projects/{matter}/documents", "{matter}" }
                                        div { class: "small muted", "{state} · {day}"
                                            if row.matters.len() > 1 { " · {row.matters.len()} matters" } }
                                    } else { span { class: "muted", "—" } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn blank_list(view: &GovFormsView) -> Element {
    let mut jurisdictions: Vec<&str> = view.rows.iter().map(|r| r.jurisdiction.as_str()).collect();
    jurisdictions.sort_unstable();
    jurisdictions.dedup();
    let term = view.term.to_lowercase();
    let rows: Vec<&GovFormRow> = view
        .rows
        .iter()
        .filter(|r| view.jurisdiction.is_empty() || r.jurisdiction == view.jurisdiction)
        .filter(|r| {
            term.is_empty()
                || format!("{} {} {}", r.code, r.title, r.jurisdiction)
                    .to_lowercase()
                    .contains(&term)
        })
        .collect();
    let all_href = forms_href("blank", "", &view.term);
    let switch: Vec<(&str, String)> = jurisdictions
        .iter()
        .map(|j| (*j, forms_href("blank", j, &view.term)))
        .collect();
    rsx! {
        div { class: "filters",
            div { class: "seg",
                a { class: if view.jurisdiction.is_empty() { "on" } else { "" }, href: "{all_href}", "All" }
                for (j, href) in switch {
                    a { class: if view.jurisdiction == j { "on" } else { "" }, href: "{href}", "{j}" }
                }
            }
            span { class: "grow" }
            {search_form(view)}
        }
        if rows.is_empty() {
            div { class: "empty", "Nothing matches." }
        } else {
            div { class: "card table-wrap",
                table { class: "table",
                    thead { tr { th { "Form" } th { "Jurisdiction" } th { class: "hide-sm", "Source" } th {} } }
                    tbody {
                        for row in rows {
                            tr { key: "{row.code}", style: "cursor:default",
                                td { b { style: "font-weight:600", "{row.title}" } div { span { class: "code", "{row.code}" } } }
                                td { span { class: "tag grey", "{row.jurisdiction}" } }
                                td { class: "hide-sm",
                                    a { class: "link small", href: "{row.origin_url}", target: "_blank", rel: "noopener noreferrer", "{source_host(&row.origin_url)}" }
                                }
                                td { class: "r", a { class: "btn sm", href: "/app/forms/{row.code}.pdf", "Download blank" } }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The Forms page, server-side rendered with the rows already in the markup.
#[component]
pub fn GovForms() -> Element {
    crate::workspace_page(
        list_gov_forms,
        "gov-forms",
        "Failed to load the form registry.",
        |view| {
            rsx! {
                document::Title { "Notations · Navigator" }
                crate::redesign::Shell {
                    destinations: view.shell.counts.destinations(view.role, None, true),
                    active: "Notations",
                    logo: view.logo.clone(),
                    person: view.shell.person.clone(),
                    firms: crate::redesign::ShellFirms { firms: view.shell.firms.clone(), selected: None, path: PATH.into() },
                    alerts: view.shell.counts.overdue(),
                    {forms_body(&view)}
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(code: &str, title: &str, jurisdiction: &str) -> GovFormRow {
        GovFormRow {
            code: code.to_string(),
            title: title.to_string(),
            jurisdiction: jurisdiction.to_string(),
            origin_url: "https://www.nvsos.gov/businesses".to_string(),
        }
    }

    fn view(j: &str, q: &str) -> GovFormsView {
        GovFormsView {
            rows: vec![
                form("nv__llc_formation", "Nevada LLC Formation", "NV"),
                form("ca__fl_300", "Request for Order", "CA"),
            ],
            role: ViewerRole::Lawyer,
            jurisdiction: j.into(),
            term: q.into(),
            view: "blank".into(),
            templates: vec![TemplateRow {
                code: "retainer".into(),
                title: "Engagement letter".into(),
                source: "Shared catalog".into(),
                latest: Some((
                    "sample-litigation".into(),
                    "lawyer_review".into(),
                    "Dec 1, 2026".into(),
                )),
                matters: vec!["sample-litigation".into()],
                ..TemplateRow::default()
            }],
            ..GovFormsView::default()
        }
    }

    #[test]
    fn lists_each_form_with_its_blank_and_source() {
        let html = dioxus_ssr::render_element(forms_body(&view("", "")));
        assert!(html.contains("Nevada LLC Formation"), "{html}");
        assert!(
            html.contains(r#"href="/app/forms/nv__llc_formation.pdf""#),
            "the blank must be downloadable at its registry code: {html}",
        );
        assert!(html.contains(">nvsos.gov<"), "{html}");
        assert!(
            html.contains(r#"href="/app/forms?v=blank&#38;j=CA""#),
            "{html}"
        );
    }

    #[test]
    fn the_jurisdiction_switch_and_search_narrow_the_list() {
        let html = dioxus_ssr::render_element(forms_body(&view("CA", "")));
        assert!(
            html.contains("Request for Order") && !html.contains("Nevada LLC Formation"),
            "{html}"
        );
        let html = dioxus_ssr::render_element(forms_body(&view("", "llc")));
        assert!(
            !html.contains("Request for Order") && html.contains("Nevada LLC Formation"),
            "{html}"
        );
        let html = dioxus_ssr::render_element(forms_body(&view("NY", "")));
        assert!(html.contains("Nothing matches."), "{html}");
    }

    #[test]
    fn a_lawyer_sees_the_notations_first_with_where_each_is_used() {
        let mut v = view("", "");
        v.view = "notations".into();
        let html = dioxus_ssr::render_element(forms_body(&v));
        assert!(html.contains("Engagement letter"), "{html}");
        assert!(
            html.contains(r#"href="/app/projects/sample-litigation/documents""#),
            "{html}"
        );
        assert!(
            html.contains("Blank forms") && !html.contains("Nevada LLC Formation"),
            "{html}"
        );
    }

    #[test]
    fn a_search_narrows_the_notations_by_code_or_title() {
        let mut found = view("", "ENGAGEMENT");
        found.view = "notations".into();
        let html = dioxus_ssr::render_element(forms_body(&found));
        assert!(html.contains("Engagement letter"), "{html}");
        let mut missed = view("", "subpoena");
        missed.view = "notations".into();
        let html = dioxus_ssr::render_element(forms_body(&missed));
        assert!(!html.contains("Engagement letter"), "{html}");
    }

    /// A matter's own template is listed under the matter's code, and a run of it names the matter and sorts first.
    #[cfg(feature = "server")]
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One seeded matter, read through each view.
    async fn a_lawyers_templates_include_each_matters_own_with_its_runs() {
        use crate::workspace_agenda::server_harness::serve;
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, seed_unpinned_project_template,
            uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "gov-forms").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Forms matter").await;
            store::projects::designate_dri(
                &db,
                matter.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let unused = "synthetic-a-unused";
            seed_unpinned_project_template(&db, matter.id, unused, "A unused", "person", None)
                .await;
            let letter = "synthetic-letter";
            let template =
                seed_unpinned_project_template(&db, matter.id, letter, "Letter", "person", None)
                    .await;
            for _ in 0..2 {
                store::notations::create(
                    &db,
                    &store::notations::NewNotation::new(template.id, lawyer, matter.id, "BEGIN"),
                )
                .await
                .unwrap();
            }
            let rows = serve(
                ViewerRole::Admin,
                Some(lawyer),
                "",
                db.clone(),
                template_rows(),
            )
            .await
            .unwrap();
            assert_eq!(rows[0].code, letter);
            assert_eq!(rows[0].source, matter.code);
            assert_eq!(rows[0].matters, std::slice::from_ref(&matter.code));
            let latest = rows[0].latest.as_ref().unwrap();
            assert_eq!(
                (latest.0.as_str(), latest.1.as_str()),
                (matter.code.as_str(), "BEGIN")
            );
            let unused = rows.iter().find(|row| row.code == unused).unwrap();
            assert!(unused.matters.is_empty() && unused.latest.is_none());
            let page = serve(
                ViewerRole::Admin,
                Some(lawyer),
                "v=blank&q=%20w-9%20&j=us",
                db.clone(),
                list_gov_forms(),
            )
            .await
            .unwrap();
            assert_eq!(
                (
                    page.view.as_str(),
                    page.term.as_str(),
                    page.jurisdiction.as_str()
                ),
                ("blank", "w-9", "us")
            );
            assert_eq!(page.templates.len(), rows.len());
            let role = ViewerRole::Admin;
            let first = serve(role, Some(lawyer), "", db.clone(), list_gov_forms());
            assert_eq!(first.await.unwrap().view, "notations");
            let client = serve(
                ViewerRole::Client,
                Some(lawyer),
                "",
                db.clone(),
                list_gov_forms(),
            )
            .await
            .unwrap();
            assert!(client.view == "blank" && client.templates.is_empty());

            // The Firm Library and shared catalog are listed by where they come from, and a run of a replaced version
            // still shows its matter.
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let shelf = |code: &'static str, firm_id: Option<uuid::Uuid>| {
                sqlx::query("UPDATE template SET project_id = NULL, firm_id = $2 WHERE code = $1")
                    .bind(code)
                    .bind(firm_id)
            };
            for code in ["synthetic-shared", "synthetic-firm"] {
                seed_unpinned_project_template(&db, matter.id, code, code, "person", None).await;
            }
            shelf("synthetic-shared", None)
                .execute(pg.pool())
                .await
                .unwrap();
            shelf("synthetic-firm", Some(firm))
                .execute(pg.pool())
                .await
                .unwrap();
            sqlx::query("UPDATE template SET is_current = false WHERE id = $1")
                .bind(template.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let rows = serve(
                ViewerRole::Admin,
                Some(lawyer),
                "",
                db.clone(),
                template_rows(),
            )
            .await
            .unwrap();
            for (code, source) in [
                ("synthetic-shared", "Shared catalog"),
                ("synthetic-firm", "Firm Library"),
                (letter, "Earlier version"),
            ] {
                assert_eq!(
                    rows.iter().find(|row| row.code == code).unwrap().source,
                    source
                );
            }
            assert_eq!(rows[0].matters, std::slice::from_ref(&matter.code));
            // A run withdrawn while the page loads is left out of it.
            let withdrawn = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "FROM template t WHERE id=ANY",
                "SET session_replication_role = replica; DELETE FROM template; \
                 SET session_replication_role = DEFAULT",
                &mut |db, _| {
                    Box::pin(async move {
                        let rows = serve(ViewerRole::Admin, Some(lawyer), "", db, template_rows());
                        rows.await.unwrap().iter().any(|row| row.latest.is_some())
                    })
                },
            )
            .await;
            assert!(!withdrawn);
        })
        .await;
    }
}
