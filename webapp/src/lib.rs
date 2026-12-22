//! The Dioxus fullstack application for Neon Law Navigator.
//!
//! Phase 0 of the Dioxus adoption (issue #641) mounts this crate's [`App`]
//! into the existing `web` axum router on one low-risk page. `web` links this
//! library and server-side renders [`App`] through `dioxus-server`'s
//! `render_handler`; `navigator dev build-webapp` compiles the same crate to
//! `wasm32-unknown-unknown` (driving `dx`) to produce the same-origin client
//! bundle that hydrates that server-rendered markup.
//!
//! The component tree here stays deliberately small: Phase 0 proves the mount,
//! not the design system. Later phases rebuild the `views` components as Dioxus
//! components and migrate real page clusters onto this seam.

use dioxus::prelude::*;

#[cfg(feature = "server")]
mod server_store;

pub mod address_map;
pub mod admin_landing;
pub mod admin_leads;
pub mod admin_listing;
pub mod admin_listings;
pub mod admin_people_new;
pub mod admin_unassigned_project_detail;
pub mod app_chrome;
pub mod assistant_chat;
pub mod astrocartography;
pub mod astrology_chart;
#[cfg(feature = "server")]
pub mod auth_pages;
pub mod blog_index;
pub mod blog_post;
pub mod brand_blog_posts;
pub mod brand_style;
pub mod brand_website;
pub mod brands_edit;
pub mod brands_home;
pub mod brands_new;
pub mod charts;
pub mod clause_editor;
pub mod clause_library;
pub mod clerk;
pub mod cli_release;
pub mod client_intake;
pub mod client_preview;
pub mod client_timeline;
pub mod client_workspace;
pub mod components;
pub mod contact_page;
pub mod contract_review;
pub mod conversation;
pub mod csrf;
pub mod design;
mod ephemeris_labels;
pub mod local_path;
pub mod sandbox;
// Server-only: the DocuSign consent callback is returned inline from
// `portal` rather than a Dioxus router, so it renders its component through
// the standalone SSR document seam.
#[cfg(feature = "server")]
pub mod document_link;
#[cfg(feature = "server")]
pub mod docusign_consent;
pub mod entity_edit;
pub mod entity_list;
pub mod entity_new;
pub mod entity_types;
// Server-only: these are rendered inline from `portal`'s handlers, so they need
// the SSR renderer, `axum`'s response type, and the `views` brand seam — none of
// which the wasm client build links. Gated like `public_chrome`'s constructors,
// which they call.
pub mod browser_assets;
pub mod catalog_certificate_sent;
pub mod catalog_display;
pub mod catalog_index;
pub mod catalog_material;
pub mod catalog_slide_body;
pub mod catalog_slides;
pub mod catalog_step;
pub mod contact_profile;
pub mod court_date_review;
pub mod deployment_keys;
mod document_folder;
#[cfg(feature = "server")]
pub mod error_pages;
pub mod expunge_document;
pub mod expunge_requests;
pub mod firm_edit;
mod firm_expenses;
pub mod firm_footer;
pub mod firm_invoice_graphs;
pub mod firm_move;
pub mod firm_new;
pub mod firm_show;
pub mod free_resources;
pub mod glossary_page;
pub mod gov_forms;
pub mod graph_views;
#[cfg(feature = "server")]
pub mod guieb_shook;
pub mod harvard_outline;
#[cfg(feature = "server")]
pub mod hearing_coverage;
pub mod home;
pub mod html_escape;
pub mod inbox;
mod inbox_composer;
pub mod inbox_triage;
pub mod intake_review;
pub mod item_drawer;
pub mod keyboard;
pub mod lawyer_dashboard;
pub mod lawyer_project_communications;
pub mod lawyer_project_detail;
pub mod lawyer_project_documents;
pub mod lawyer_project_notations;
pub mod lawyer_project_participation;
pub mod lawyer_project_testimonial;
pub mod lead_capture;
pub mod lead_sources;
pub mod legal_page;
pub mod letter_detail;
pub mod lifecycle_letters;
pub mod litigation_page;
pub mod marketing_page;
pub mod matter_directory;
pub mod matter_redesign;
pub mod matter_surface;
pub mod notation_demo;
pub mod notation_document_review;
pub mod notation_draft;
pub mod notation_outline;
pub mod notation_preview;
mod notation_preview_storage;
pub mod notation_run;
pub mod notation_show;
pub mod notation_workflow;
pub mod notations_about;
pub mod outcome_calibration;
pub mod owner_home;
pub mod people;
pub mod person_show;
pub mod personal_chart;
pub mod plan_intake;
pub mod playbooks;
pub mod portal_project_detail;
pub mod portal_project_list;
pub mod private_chart;
pub mod profile;
pub mod project_billing;
pub mod project_calendar;
pub mod project_deadlines;
pub mod project_document_detail;
pub mod project_edit;
pub mod project_list;
pub mod project_new;
pub mod project_notation;
pub mod project_participation;
pub mod project_resources;
pub mod project_stages;
pub mod project_tasks;
pub mod project_timeline;
pub mod projected_cash;
pub mod public_chrome;
pub mod purchases;
pub mod reask;
#[cfg(feature = "server")]
pub mod record_citation_review;
pub mod redesign;
pub mod retainer_start;
pub mod review;
pub mod schedules;
pub mod sections;
pub mod services_search;
pub mod source_repository;
pub mod start_door;
pub mod team_home;
pub mod team_page;
pub mod template_gallery;
pub mod testimonials_page;
pub mod transactional_page;
pub mod walker_step;
pub mod whatsapp_export;
pub mod workspace_agenda;
pub mod workspace_contacts;
pub mod workspace_documents;
pub mod world_page;

/// The root component `web` renders on the server and the wasm client
/// hydrates in the browser.
///
/// The markup is fully server-rendered — readable before any JavaScript runs —
/// and the same markup is what the WebAssembly bundle hydrates in the browser.
#[allow(non_snake_case)]
pub fn App() -> Element {
    // The Vesta `/world` page first: `portal::dioxus_app::world_router`
    // injects `InjectedWorld` as a request extension, and `world_page_view`
    // reads it back. The client resumes the cached result from the
    // hydration blob and renders the same tree the server did — the same
    // `matched`-flag pattern the notation draft door uses below.
    let world = use_server_future(world_page::world_page_view)?;
    if let Some(Ok(view)) = &*world.read() {
        if view.matched {
            return rsx! {
                world_page::WorldPage {
                    chrome: view.chrome.clone(),
                    content: view.content.clone(),
                }
            };
        }
    }

    let notation_preview = use_server_future(notation_preview::notation_preview_view)?;
    if let Some(Ok(view)) = &*notation_preview.read() {
        if !view.content.title.is_empty() {
            return rsx! {
                notation_preview::NotationPreviewPage {
                    chrome: view.chrome.clone(),
                    content: view.content.clone(),
                    mode: view.mode,
                }
            };
        }
    }

    // `navigator notation preview`'s draft door (LAW-29), sharing this one
    // `FullstackState` with the preview route above rather than getting its
    // own — see `portal::dioxus_app::notation_preview_router`'s doc comment
    // for why a second one destabilizes this process's Dioxus render-task
    // pool. `matched` is what tells a draft request (including one for an
    // unknown or expired id) apart from every other route sharing this App.
    let notation_draft = use_server_future(notation_draft::notation_draft_view)?;
    if let Some(Ok(view)) = &*notation_draft.read() {
        if view.matched {
            return rsx! {
                notation_draft::NotationDraftPage {
                    chrome: view.chrome.clone(),
                    content: view.content.clone(),
                    run_path: view.run_path.clone(),
                }
            };
        }
    }

    rsx! {
        main { id: "dioxus-demo" }
    }
}

pub mod communication_dashboard;

pub mod billing_dashboard;
pub mod billing_entry;
pub mod billing_expenses;
pub mod billing_pages;

#[cfg(all(test, feature = "server"))]
mod tests {
    use dioxus::prelude::*;

    /// Render the root for a request carrying `injected`, the way a portal router mounts it.
    fn render_app(injected: axum::http::Extensions) -> String {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(crate::public_chrome::in_public_request(
            move |extensions| extensions.extend(injected),
            async {
                let mut dom = VirtualDom::new(super::App);
                dom.rebuild_in_place();
                dom.wait_for_suspense().await;
                dioxus_ssr::render(&dom)
            },
        ))
    }

    #[test]
    fn the_root_renders_the_page_its_router_injected() {
        let mut world = axum::http::Extensions::new();
        world.insert(crate::world_page::InjectedWorld(
            crate::world_page::WorldContent {
                page_title: "Synthetic world".to_owned(),
                ..Default::default()
            },
        ));
        let html = render_app(world);
        assert!(html.contains("<h1>Synthetic world</h1>"), "{html}");

        let mut preview = axum::http::Extensions::new();
        preview.insert(crate::notation_preview::InjectedNotationPreview {
            content: crate::notation_preview::NotationPreviewContent {
                title: "Synthetic notation".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        });
        let html = render_app(preview);
        assert!(html.contains("Synthetic notation"), "{html}");

        let mut draft = axum::http::Extensions::new();
        draft.insert(crate::notation_draft::InjectedNotationDraft::default());
        let html = render_app(draft);
        assert!(html.contains("Draft not found"), "{html}");

        let html = render_app(axum::http::Extensions::new());
        assert!(html.contains(r#"<main id="dioxus-demo">"#), "{html}");
    }
}
