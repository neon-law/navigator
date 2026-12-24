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

/// Reading and searching the text a test inspects.
#[cfg(test)]
pub(crate) mod test_text {
    /// Where `needle` starts in `text`.
    #[track_caller]
    pub(crate) fn position(text: &str, needle: &str) -> usize {
        match text.find(needle) {
            Some(at) => at,
            None => panic!("missing {needle:?} in: {text}"),
        }
    }

    /// A source file of the repository.
    #[track_caller]
    pub(crate) fn read(path: impl AsRef<std::path::Path>) -> String {
        let path = path.as_ref();
        match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => panic!("read {}: {error}", path.display()),
        }
    }

    #[test]
    #[should_panic(expected = "missing \"needle\" in: a synthetic page")]
    fn a_missing_needle_is_named_with_the_text_it_is_missing_from() {
        position("a synthetic page", "needle");
    }

    #[test]
    #[should_panic(expected = "read synthetic/absent.css: ")]
    fn an_unreadable_file_is_named() {
        read("synthetic/absent.css");
    }
}

/// Drives a component's event listeners natively, so a test can observe what
/// a click or an edit does to the next render.
#[cfg(test)]
pub(crate) mod test_events {
    use dioxus::dioxus_core::{ElementId, Event, Mutation, Mutations};
    use dioxus::html::geometry::{ClientPoint, ElementPoint, PagePoint, ScreenPoint};
    use dioxus::html::input_data::{MouseButton, MouseButtonSet};
    use dioxus::html::{
        AnimationData, CancelData, ClipboardData, CompositionData, DragData, FileData, FocusData,
        FormValue, HasFileData, HasFormData, HasKeyboardData, HasMouseData, HtmlEventConverter,
        ImageData, InteractionElementOffset, InteractionLocation, MediaData, ModifiersInteraction,
        PlatformEventData, PointerData, PointerInteraction, ResizeData, ScrollData, SelectionData,
        ToggleData, TouchData, TransitionData, VisibleData, WheelData,
    };
    use dioxus::prelude::*;
    use std::any::Any;
    use std::rc::Rc;

    /// Trait methods no listener in this crate calls.
    macro_rules! unread {
        ($($name:ident($($arg:ty),*) -> $out:ty;)*) => {
            $(fn $name(&self, $(_: $arg),*) -> $out { unimplemented!() })*
        };
    }

    #[derive(Clone)]
    struct Typed(String);

    impl HasFileData for Typed {
        unread! { files() -> Vec<FileData>; }
    }

    impl HasFormData for Typed {
        fn value(&self) -> String {
            self.0.clone()
        }
        unread! { valid() -> bool; values() -> Vec<(String, FormValue)>; as_any() -> &dyn Any; }
    }

    #[derive(Clone)]
    struct Pressed(Key);

    impl ModifiersInteraction for Pressed {
        unread! { modifiers() -> Modifiers; }
    }

    impl HasKeyboardData for Pressed {
        fn key(&self) -> Key {
            self.0.clone()
        }
        unread! {
            code() -> Code;
            location() -> Location;
            is_auto_repeating() -> bool;
            is_composing() -> bool;
            as_any() -> &dyn Any;
        }
    }

    struct Clicked;

    impl InteractionLocation for Clicked {
        unread! {
            client_coordinates() -> ClientPoint;
            screen_coordinates() -> ScreenPoint;
            page_coordinates() -> PagePoint;
        }
    }

    impl InteractionElementOffset for Clicked {
        unread! { element_coordinates() -> ElementPoint; }
    }

    impl ModifiersInteraction for Clicked {
        unread! { modifiers() -> Modifiers; }
    }

    impl PointerInteraction for Clicked {
        unread! { trigger_button() -> Option<MouseButton>; held_buttons() -> MouseButtonSet; }
    }

    impl HasMouseData for Clicked {
        unread! { as_any() -> &dyn Any; }
    }

    struct Converter;

    impl HtmlEventConverter for Converter {
        fn convert_form_data(&self, event: &PlatformEventData) -> FormData {
            FormData::new(event.downcast::<Typed>().cloned().expect("form data"))
        }
        fn convert_keyboard_data(&self, event: &PlatformEventData) -> KeyboardData {
            KeyboardData::new(event.downcast::<Pressed>().cloned().expect("key data"))
        }
        fn convert_mounted_data(&self, _: &PlatformEventData) -> MountedData {
            MountedData::from(())
        }
        fn convert_mouse_data(&self, _: &PlatformEventData) -> MouseData {
            MouseData::new(Clicked)
        }
        unread! {
            convert_animation_data(&PlatformEventData) -> AnimationData;
            convert_cancel_data(&PlatformEventData) -> CancelData;
            convert_clipboard_data(&PlatformEventData) -> ClipboardData;
            convert_composition_data(&PlatformEventData) -> CompositionData;
            convert_drag_data(&PlatformEventData) -> DragData;
            convert_focus_data(&PlatformEventData) -> FocusData;
            convert_image_data(&PlatformEventData) -> ImageData;
            convert_media_data(&PlatformEventData) -> MediaData;
            convert_pointer_data(&PlatformEventData) -> PointerData;
            convert_resize_data(&PlatformEventData) -> ResizeData;
            convert_scroll_data(&PlatformEventData) -> ScrollData;
            convert_selection_data(&PlatformEventData) -> SelectionData;
            convert_toggle_data(&PlatformEventData) -> ToggleData;
            convert_touch_data(&PlatformEventData) -> TouchData;
            convert_transition_data(&PlatformEventData) -> TransitionData;
            convert_visible_data(&PlatformEventData) -> VisibleData;
            convert_wheel_data(&PlatformEventData) -> WheelData;
        }
    }

    /// A mounted component and the listeners its renders have attached, in
    /// the order they were attached.
    pub(crate) struct Mounted {
        pub(crate) dom: VirtualDom,
        listeners: Vec<(String, ElementId)>,
    }

    impl Mounted {
        pub(crate) fn new(mut dom: VirtualDom) -> Self {
            dioxus::html::set_event_converter(Box::new(Converter));
            let edits = dom.rebuild_to_vec();
            let mut mounted = Self {
                dom,
                listeners: Vec::new(),
            };
            mounted.track(edits);
            mounted
        }

        fn track(&mut self, edits: Mutations) {
            for edit in edits.edits {
                match edit {
                    Mutation::NewEventListener { name, id } => self.listeners.push((name, id)),
                    Mutation::Remove { id } => self.listeners.retain(|(_, kept)| *kept != id),
                    _ => {}
                }
            }
        }

        /// How many listeners for `name` are attached.
        pub(crate) fn count(&self, name: &str) -> usize {
            let named = self.listeners.iter().filter(|(event, _)| event == name);
            named.count()
        }

        fn fire(&mut self, name: &str, nth: usize, data: Box<dyn Any>) {
            let mut named = self.listeners.iter().filter(|(event, _)| event == name);
            let (_, id) = *named.nth(nth).expect("a listener is attached there");
            let data: Rc<dyn Any> = Rc::new(PlatformEventData::new(data));
            let runtime = self.dom.runtime();
            runtime.handle_event(name, Event::new(data, true), id);
            let edits = self.dom.render_immediate_to_vec();
            self.track(edits);
        }

        /// Click the `nth` element that listens for clicks.
        pub(crate) fn click(&mut self, nth: usize) {
            self.fire("click", nth, Box::new(()));
        }

        /// Send `value` to the `nth` listener for the form event `name`.
        pub(crate) fn form(&mut self, name: &str, nth: usize, value: &str) {
            self.fire(name, nth, Box::new(Typed(value.to_owned())));
        }

        /// Press `key` on the `nth` element that listens for key presses.
        pub(crate) fn keydown(&mut self, nth: usize, key: Key) {
            self.fire("keydown", nth, Box::new(Pressed(key)));
        }

        /// Tell the `nth` mounted-listener its element reached the page.
        pub(crate) fn mount(&mut self, nth: usize) {
            self.fire("mounted", nth, Box::new(()));
        }

        pub(crate) fn html(&self) -> String {
            dioxus_ssr::render(&self.dom)
        }
    }
}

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

/// A route entry's page: load its view on the server, then render it. The clone
/// leaves the read guard behind, because the rendered page outlives it.
fn loaded_page<T, F>(
    load: fn() -> F,
    page: fn(T) -> dioxus::prelude::Element,
) -> dioxus::prelude::Element
where
    T: Clone + serde::Serialize + serde::de::DeserializeOwned + 'static,
    F: std::future::Future<Output = Result<T, dioxus::prelude::ServerFnError>> + 'static,
{
    use dioxus::prelude::*;
    let resource = use_server_future(load)?;
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        _ => return rsx! {},
    };
    page(view)
}

/// A workspace route entry: [`loaded_page`], except that a refused loader shows
/// `failed` in the page's own landmark `id`.
fn workspace_page<T, F>(
    load: fn() -> F,
    id: &'static str,
    failed: &'static str,
    page: fn(T) -> dioxus::prelude::Element,
) -> dioxus::prelude::Element
where
    T: Clone + serde::Serialize + serde::de::DeserializeOwned + 'static,
    F: std::future::Future<Output = Result<T, dioxus::prelude::ServerFnError>> + 'static,
{
    use dioxus::prelude::*;
    let resource = use_server_future(load)?;
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        unanswered => {
            let text = unanswered.as_ref().map_or("Loading…", |_| failed);
            return rsx! { main { id, p { "{text}" } } };
        }
    };
    page(view)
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
        render(super::App, injected)
    }

    fn render(page: fn() -> Element, injected: axum::http::Extensions) -> String {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(crate::public_chrome::in_public_request(
            move |extensions| extensions.extend(injected),
            async {
                let mut dom = VirtualDom::new(page);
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

    type Loaded = std::future::Ready<Result<String, ServerFnError>>;

    fn answers() -> Loaded {
        std::future::ready(Ok("synthetic content".to_owned()))
    }

    fn refuses() -> Loaded {
        std::future::ready(Err(ServerFnError::new("synthetic outage")))
    }

    fn public_page(load: fn() -> Loaded) -> Element {
        super::loaded_page(load, |text| rsx! { main { "{text}" } })
    }

    fn workspace_page(load: fn() -> Loaded) -> Element {
        let page = |text| rsx! { main { "{text}" } };
        super::workspace_page(load, "synthetic", "Failed to load.", page)
    }

    /// A route entry shows its page once the loader answers. A refused loader
    /// leaves a public page empty and says so on a workspace page.
    #[test]
    fn a_route_entry_shows_its_page_only_when_the_loader_answers() {
        let none = axum::http::Extensions::new;
        let shown = "<main>synthetic content</main>";
        assert_eq!(render(|| public_page(answers), none()), shown);
        assert!(!render(|| public_page(refuses), none()).contains("main"));
        assert_eq!(render(|| workspace_page(answers), none()), shown);
        assert_eq!(
            render(|| workspace_page(refuses), none()),
            r#"<main id="synthetic"><p>Failed to load.</p></main>"#
        );
    }

    /// A portal page opened without a code or a signed-in reader says so.
    #[test]
    fn a_portal_page_without_its_record_says_it_was_not_found() {
        type Page = fn() -> Element;
        for (page, answer) in [
            (
                crate::notation_show::NotationShow as Page,
                "Notation not found",
            ),
            (crate::assistant_chat::AssistantChat, "Chat not found"),
        ] {
            let html = render(page, axum::http::Extensions::new());
            assert!(html.contains(answer), "{html}");
        }
    }
}
