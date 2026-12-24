//! `GET /app/forms/view/{code}`: one notation from the Notations page, inside Navigator (Waleed, 2026-12-05: each
//! row opens its notation). It shows the current version a lawyer can use: the shared catalog's, their firm
//! library's, or one on a matter they are on. The page carries what the row summarizes (where it comes from, the
//! form it fills, the matters that use it) and the template itself, highlighted paragraph by paragraph as the
//! public preview renders it.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;

/// The route, mounted beside the Notations page.
pub const PATH: &str = "/app/forms/view/{code}";

/// The link a Notations row opens.
#[must_use]
pub fn href(code: &str) -> String {
    format!("/app/forms/view/{code}")
}

/// One notation, as the page shows it.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotationShowView {
    pub found: bool,
    pub code: String,
    pub title: String,
    /// "Shared catalog", "Firm Library" or the matter code it belongs to.
    pub source: String,
    pub kind: Option<String>,
    pub form_code: Option<String>,
    /// The template rendered as the public preview renders it; empty when its body could not be read.
    pub stage_html: String,
    /// The matters with a run of it, as on the Notations page.
    pub matters: Vec<String>,
    pub role: ViewerRole,
    #[serde(default)]
    shell: crate::inbox::InboxShell,
    #[serde(default)]
    logo: Option<crate::components::AppLogo>,
}

/// The notation the path names, if this lawyer can use it.
#[server]
pub async fn notation_show_view() -> Result<NotationShowView, ServerFnError> {
    use dioxus_fullstack_core::FullstackContext;
    let role = FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    let code = FullstackContext::extract::<axum::extract::Path<String>, _>()
        .await
        .map(|axum::extract::Path(code)| code)
        .unwrap_or_default();
    let mut view = if role.is_lawyer_tier() {
        crate::server_store::with_request_store(load(code)).await?
    } else {
        NotationShowView::default()
    };
    view.role = role;
    view.shell = crate::server_store::with_request_store(async {
        Ok(crate::inbox::inbox_shell(role).await)
    })
    .await
    .unwrap_or_default();
    view.logo = crate::app_chrome::app_logo_from_context().await;
    Ok(view)
}

#[cfg(feature = "server")]
async fn load(code: String) -> Result<NotationShowView, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let Some(row) = crate::gov_forms::template_rows()
        .await?
        .into_iter()
        .find(|row| row.code == code)
    else {
        return Ok(NotationShowView::default());
    };
    let db = consume_context::<store::application_store::ApplicationStore>();
    let storage = consume_context::<std::sync::Arc<dyn cloud::StorageService>>();
    let scope = crate::workspace_agenda::project_scope(&db).await?;
    // The version the row names: a matter's own, else the firm library's, else the shared catalog's.
    let mut candidates = Vec::new();
    if let Some(project) = scope.projects.iter().find(|p| p.code == row.source) {
        candidates.extend(
            store::templates::list_for_project(&db, project.id)
                .await
                .map_err(server_error)?,
        );
    }
    for firm in scope.projects.iter().filter_map(|p| p.firm_id) {
        candidates.extend(
            store::templates::list_for_firm(&db, firm)
                .await
                .map_err(server_error)?,
        );
    }
    candidates.extend(
        store::templates::list_current(&db)
            .await
            .map_err(server_error)?
            .into_iter()
            .filter(|t| t.project_id.is_none()),
    );
    let stage_html = match candidates.into_iter().find(|t| t.code == code) {
        Some(template) => match store::templates::body(&db, &storage, &template).await {
            Ok(source) => {
                views::harvard_outline::stage_html(&views::harvard_outline::parse(&source))
            }
            Err(error) => {
                tracing::warn!(%error, code, "notation body could not be read");
                String::new()
            }
        },
        None => String::new(),
    };
    Ok(NotationShowView {
        found: true,
        code: row.code,
        title: row.title,
        source: row.source,
        kind: row.kind,
        form_code: row.form_code,
        stage_html,
        matters: row.matters,
        ..NotationShowView::default()
    })
}

/// The page body, prop-driven so it renders in tests.
pub fn body(view: &NotationShowView) -> Element {
    if !view.found {
        return rsx! {
            div { class: "page-head", div { h1 { "Notation not found" } p { "It is not in the catalog, your firm library or any matter you are on." } } }
            a { class: "btn", href: crate::gov_forms::PATH, "Back to Notations" }
        };
    }
    rsx! {
        div { class: "small muted", a { href: crate::gov_forms::PATH, "Notations" } " / " span { class: "code", "{view.code}" } }
        div { class: "page-head",
            div {
                h1 { "{view.title}" }
                p { class: "muted",
                    "{view.source}"
                    if let Some(kind) = &view.kind { " · {kind}" }
                }
            }
        }
        div { class: "card", style: "padding:14px 16px;margin-bottom:16px",
            div { class: "row-2",
                div { span { class: "lbl", "Fills" }
                    div {
                        if let Some(form) = &view.form_code {
                            a { class: "link", href: "/app/forms/{form}.pdf", "{form}" }
                        } else { span { class: "muted", "Its own document" } }
                    }
                }
                div { span { class: "lbl", "Used on" }
                    div {
                        if view.matters.is_empty() { span { class: "muted", "No matter yet" } }
                        for (i, matter) in view.matters.iter().enumerate() {
                            if i > 0 { ", " }
                            a { class: "code", href: "/app/projects/{matter}/documents", "{matter}" }
                        }
                    }
                }
            }
        }
        if view.stage_html.is_empty() {
            div { class: "empty", "The template’s text could not be read." }
        } else {
            div { class: "notation-show", dangerous_inner_html: "{view.stage_html}" }
        }
    }
}

/// One notation inside Navigator.
#[component]
pub fn NotationShow() -> Element {
    let resource = use_server_future(notation_show_view)?;
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => return rsx! { main { p { "Failed to load the notation." } } },
        None => return rsx! { main { p { "Loading…" } } },
    };
    rsx! {
        document::Title { "{view.title} · Notations · Navigator" }
        crate::redesign::Shell {
            destinations: view.shell.counts.destinations(view.role, None, true),
            active: "Notations",
            logo: view.logo.clone(),
            person: view.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: view.shell.firms.clone(), selected: None, path: crate::gov_forms::PATH.into() },
            alerts: view.shell.counts.overdue(),
            {body(&view)}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notation_shows_its_source_form_matters_and_text() {
        let view = NotationShowView {
            found: true,
            code: "nv__llc_formation".into(),
            title: "Nevada LLC Formation".into(),
            source: "Shared catalog".into(),
            kind: Some("filing".into()),
            form_code: Some("nv__llc_formation".into()),
            stage_html: "<article class=\"harvard-stage\">Articles</article>".into(),
            matters: vec!["acme".into(), "zenith".into()],
            ..NotationShowView::default()
        };
        let html = dioxus_ssr::render_element(body(&view));
        for expected in [
            "Nevada LLC Formation",
            "Shared catalog · filing",
            "href=\"/app/forms/nv__llc_formation.pdf\"",
            "href=\"/app/projects/acme/documents\"",
            "href=\"/app/projects/zenith/documents\"",
            "<article class=\"harvard-stage\">Articles</article>",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        let missing = dioxus_ssr::render_element(body(&NotationShowView::default()));
        assert!(missing.contains("Notation not found"));
        assert_eq!(href("basic_will"), "/app/forms/view/basic_will");
    }

    /// A matter's own notation shows its outline; one whose body cannot be read still shows, without a stage; an
    /// unknown code and a client viewer find nothing.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn a_matters_own_notation_shows_with_its_outline_when_its_body_reads() {
        use crate::workspace_agenda::server_harness::serve;
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, seed_unpinned_project_template,
            uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(store::test_support::MemoryStorage::default());
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "notation-show").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Notation matter").await;
            store::projects::designate_dri(&db, matter.id, lawyer, store::projects::DriSide::Lawyer)
                .await
                .unwrap();
            let text = "---\ntitle: Synthetic letter\n---\n\n# I. Scope\n\nThe firm will draft one letter.\n";
            let asset_id = store::assets::ingest_content(&db, &storage, text.as_bytes(), "text/markdown")
                .await
                .unwrap();
            store::templates::save_version(
                &db,
                Some(matter.id),
                "synthetic-letter",
                store::templates::Version {
                    title: "Synthetic letter".into(),
                    respondent_type: "person".into(),
                    asset_id: Some(asset_id),
                    form_code: None,
                    kind: None,
                    source_commit_sha: Some(store::test_support::SYNTHETIC_COMMIT_SHA.into()),
                },
            )
            .await
            .unwrap();
            let unread = "synthetic-unread";
            seed_unpinned_project_template(&db, matter.id, unread, "Unread", "person", None).await;
            let show = |code: &'static str| {
                let storage = storage.clone();
                serve(ViewerRole::Admin, Some(lawyer), "", db.clone(), async move {
                    provide_context(storage);
                    load(code.to_string()).await
                })
            };
            let shown = show("synthetic-letter").await.unwrap();
            assert!(shown.found);
            assert_eq!(shown.source, matter.code);
            assert!(shown.stage_html.contains("Scope"), "{}", shown.stage_html);
            let unread = show(unread).await.unwrap();
            assert!(unread.found && unread.stage_html.is_empty());
            assert!(!show("synthetic-absent").await.unwrap().found);
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            // The Firm Library's copy shows too, and a run keeps a withdrawn one on the page without its text.
            sqlx::query("UPDATE template SET project_id = NULL, firm_id = $1 WHERE code = 'synthetic-letter'")
                .bind(firm)
                .execute(pg.pool())
                .await
                .unwrap();
            let library = show("synthetic-letter").await.unwrap();
            assert_eq!(library.source, "Firm Library");
            assert!(library.stage_html.contains("Scope"));
            let template: uuid::Uuid = sqlx::query_scalar(
                "UPDATE template SET is_current = false WHERE code = 'synthetic-letter' RETURNING id",
            )
            .fetch_one(pg.pool())
            .await
            .unwrap();
            store::notations::create(
                &db,
                &store::notations::NewNotation::new(template, lawyer, matter.id, "BEGIN"),
            )
            .await
            .unwrap();
            let withdrawn = show("synthetic-letter").await.unwrap();
            assert_eq!(withdrawn.source, "Earlier version");
            assert!(withdrawn.found && withdrawn.stage_html.is_empty());
            let client = Box::pin(serve(ViewerRole::Client, Some(lawyer), "", db.clone(), notation_show_view()))
                .await
                .unwrap();
            assert!(!client.found && client.role == ViewerRole::Client);
            store::test_support::hide_table(&pg, "template").await;
            assert!(show("synthetic-letter").await.is_err());
            store::test_support::restore_table(&pg, "template").await;
        })
        .await;
    }
}
