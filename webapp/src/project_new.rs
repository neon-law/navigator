//! The lawyer "add project" (matter-open) form as a Dioxus component (#956
//! Phase 4) — `/app/projects/new`.
//!
//! The successor to the `views::pages::admin::projects::new_form` and its
//! two HTMX inline-create modals. Three native forms on one page, no JavaScript:
//!
//! - the **matter-open** form, posting to the unchanged `POST /app/projects`;
//! - **New entity**, posting to `POST /app/projects/new/entity`; and
//! - **New client**, posting to `POST /app/projects/new/client`.
//!
//! The two inline creates were a Bootstrap modal swapped over HTMX, with an
//! out-of-band `<select>` swap writing the new record into the matter form's
//! picker. They are now post/redirect/get: each handler creates the record and
//! redirects back here with `?entity=` / `?client=` naming it, and this loader
//! preselects it in the matching picker. A refusal redirects back with
//! `?entity_error=` / `?client_error=` and the submitted values echoed, so the
//! disclosure re-opens showing the error over what was typed.
//!
//! The matter-open form's own refusals travel the same way: `POST
//! /app/projects` redirects back with `?error=` plus every submitted field, so
//! a refused open (a missing attestation, a blocking conflict, a code clash)
//! re-renders with nothing retyped. The conflict attestation is the one field
//! never re-checked — the opening attorney re-attests on the corrected submit.
//!
//! # Authorization
//!
//! Lawyer tier (at this firm `lawyer` is an attorney), hidden rather than refused.
//! The reads run the same `store` calls the handler made; there is no `/api`
//! read cluster for the entity/client pickers yet, and when one lands
//! (#866) this loader moves onto it.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{Choice, Field, PersonChoice};
use crate::people::ViewerRole;
use crate::project_edit::{entity_options, DESCRIPTION_HELP, ENTITY_HELP};

/// Everything the create page reads off the query string: the three forms'
/// error flashes, the ids of a just-created entity/client, and the echoed
/// values a refused submit carries back so nothing is retyped.
#[derive(Deserialize, Serialize, Clone, Default, PartialEq, Eq)]
pub struct ProjectNewQuery {
    // The matter-open form.
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub client_dri_person_id: Option<String>,
    /// A non-authoritative name/email filter for the client directory.
    #[serde(default)]
    pub client_dri_person_id_search: Option<String>,
    #[serde(default)]
    pub scope_of_services: Option<String>,
    /// The entity the inline create just made — preselected in the picker.
    #[serde(default)]
    pub entity: Option<String>,
    /// The client the inline create just made — preselected in the DRI picker.
    #[serde(default)]
    pub client: Option<String>,
    // The "New entity" disclosure.
    #[serde(default)]
    pub entity_error: Option<String>,
    #[serde(default)]
    pub entity_name: Option<String>,
    #[serde(default)]
    pub entity_type_id: Option<String>,
    #[serde(default)]
    pub jurisdiction_id: Option<String>,
    // The "New client" disclosure.
    #[serde(default)]
    pub client_error: Option<String>,
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub client_email: Option<String>,
    /// The name the Client step's conflicts check searched for.
    #[serde(default)]
    pub conflict: Option<String>,
}

/// One `<option>` with an id value and a display label — the shape every picker
/// on this page renders.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct IdChoice {
    pub id: String,
    pub label: String,
}

/// The rendered "add project" page: the three forms' options and echoed values.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProjectNewView {
    /// `false` for a non-lawyer caller — the page renders not-found under a
    /// committed `404`, the way the handler hid the route.
    pub found: bool,
    pub entities: Vec<crate::project_edit::EntityOption>,
    /// Existing `client`-role persons: a matter's client-side DRI is a real,
    /// pre-existing client of record, never a firm attorney.
    pub clients: Vec<PersonChoice>,
    pub entity_types: Vec<IdChoice>,
    pub jurisdictions: Vec<IdChoice>,
    pub csrf_token: String,
    pub query: ProjectNewQuery,
    /// Every client and contact on the viewer's matters whose name matches `query.conflict`.
    #[serde(default)]
    pub conflict_hits: Vec<crate::lawyer_dashboard::reports::ConflictHit>,
    pub role: ViewerRole,
    /// The deploy's brand mark for the navbar. `None` when the mounted brand
    /// configures none.
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    /// The deploy's firm name, for the document title. Resolved from the
    /// request-scoped branding rather than written into the copy, so a
    /// white-label deploy's tab reads its own name.
    #[serde(default)]
    pub firm_name: String,
}

/// Load the matter-open form: the entity and client pickers, plus the
/// entity-type and jurisdiction pickers the inline "New entity" form needs.
#[server]
#[cfg_attr(feature = "server", allow(clippy::too_many_lines))]
pub async fn get_project_new_form() -> Result<ProjectNewView, ServerFnError> {
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    if !role.is_lawyer_tier() {
        dioxus_fullstack_core::FullstackContext::commit_http_status(
            axum::http::StatusCode::NOT_FOUND,
            None,
        );
        return Ok(ProjectNewView {
            found: false,
            role,
            logo: crate::app_chrome::app_logo_from_context().await,
            tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
            ..ProjectNewView::default()
        });
    }
    let csrf_token = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::csrf::CsrfToken>,
        _,
    >()
    .await
    .map(|axum::Extension(token)| token.0)
    .unwrap_or_default();
    let query = dioxus_fullstack_core::FullstackContext::extract::<
        axum::extract::Query<ProjectNewQuery>,
        _,
    >()
    .await
    .map(|axum::extract::Query(q)| q)
    .unwrap_or_default();

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let entities = store::entities::all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .into_iter()
        .map(|e| crate::project_edit::EntityOption {
            id: e.id.to_string(),
            name: e.name,
        })
        .collect();
    // The client roster is filtered in Rust: `persons` is in the other
    // engine and the directory read has no role predicate.
    let clients = store::persons::list_directory(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .into_iter()
        .filter(|p| p.role == store::persons::Role::Client)
        .map(|p| PersonChoice::new(p.id.to_string(), p.name, p.email))
        .collect();
    // The entity-type reference table lives in SurrealDB (ENG-20);
    // `list` keeps the name ordering this picker always had.
    let entity_types = store::entity_types::list(&application_store, &[])
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .into_iter()
        .map(|t| IdChoice {
            id: t.id.to_string(),
            label: t.name,
        })
        .collect();
    // The jurisdiction reference table lives in SurrealDB (ENG-20);
    // `list_all` keeps the name ordering this picker always had.
    let jurisdictions = store::jurisdictions::list_governing(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .into_iter()
        .map(|j| IdChoice {
            label: format!("{} ({})", j.name, j.code),
            id: j.id.to_string(),
        })
        .collect();

    let conflict_hits = match query.conflict.as_deref() {
        Some(name) if !name.trim().is_empty() => {
            let scope = crate::workspace_agenda::project_scope(&application_store).await?;
            crate::lawyer_dashboard::reports::conflict_search(
                &application_store,
                &scope.projects,
                name,
            )
            .await?
        }
        _ => Vec::new(),
    };

    Ok(ProjectNewView {
        firm_name: crate::app_chrome::firm_name_from_context().await,
        found: true,
        conflict_hits,
        entities,
        clients,
        entity_types,
        jurisdictions,
        csrf_token,
        query,
        role,
        logo: crate::app_chrome::app_logo_from_context().await,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
    })
}

/// Prefer a non-empty echoed value, else the empty string.
fn echoed(value: Option<&String>) -> String {
    value.cloned().unwrap_or_default()
}

/// The forms that sit outside the matter-open form. Their controls are laid out in the Client step and name their
/// form with `form=`, so no form is nested in another.
const NEW_CLIENT_FORM: &str = "nm-new-client";
const NEW_ENTITY_FORM: &str = "nm-new-entity";
const CONFLICT_FORM: &str = "nm-conflict";

/// The four steps of the prototype's retainer start, with the card each one links to.
const STEPS: [(&str, &str); 4] = [
    ("nm-client", "Client"),
    ("nm-matter", "Matter"),
    ("nm-engagement", "Engagement"),
    ("nm-setup", "Setup"),
];

fn step_card(id: &str, title: &str, sub: &str, body: Element) -> Element {
    rsx! {
        div { class: "card", id: "{id}", style: "margin-bottom:16px;scroll-margin-top:72px",
            div { class: "card-head", h2 { "{title}" } span { class: "sub", "{sub}" } }
            div { class: "card-body", {body} }
        }
    }
}

/// Step 1: the client and entity, the conflicts check, the inline creates and the attestation.
fn client_step(view: &ProjectNewView) -> Element {
    let q = &view.query;
    // A freshly created record wins over an echoed selection: the operator just made it for this matter.
    let selected_entity = q.entity.clone().or_else(|| q.entity_id.clone());
    let selected_client = q.client.clone().or_else(|| q.client_dri_person_id.clone());
    let client = Field::person_picker(
        "Client",
        "client_dri_person_id",
        "— pick the client —",
        view.clients.clone(),
        selected_client,
    )
    .person_search(q.client_dri_person_id_search.clone())
    .required()
    .help("The client this matter is for — its client-side Directly Responsible Individual. Add them below if they aren't listed.");
    let entity = Field::select(
        "Entity",
        "entity_id",
        entity_options(&view.entities),
        selected_entity,
    )
    .required()
    .help(ENTITY_HELP);
    // Never re-checked on a re-render: the opening attorney re-attests on the corrected submission, so a refused
    // open cannot leave the attestation silently ticked.
    let attestation = Field::checkbox(
        "I attest that I have checked for conflicts of interest, and that either none prevent opening this Project \
         or this Project is not legal advice",
        "attestation",
        "1",
        false,
    )
    .required();
    let searched = q
        .conflict
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    step_card(
        "nm-client",
        "Client",
        "Who the matter is for",
        rsx! {
            {client.render()}
            {entity.render()}
            div { class: "nm-conflict",
                {Field::input("Conflicts check", "conflict", q.conflict.clone().unwrap_or_default(), "search")
                    .placeholder("A name: the client, the other side, a witness")
                    .id("nm-conflict-name")
                    .form(CONFLICT_FORM)
                    .render()}
                button { class: "nav-btn", r#type: "submit", form: CONFLICT_FORM, style: "margin-bottom:12px", {crate::redesign::ic("shield")} "Run conflicts check" }
                match searched {
                    None => rsx! { p { class: "small muted", "Searches every client and contact on your matters." } },
                    Some(name) if view.conflict_hits.is_empty() => rsx! {
                        p { class: "small", style: "margin-top:8px", span { class: "tag green", "No conflicts" } " No one named “{name}” on your matters." }
                    },
                    Some(_) => rsx! {
                        p { class: "small", style: "margin-top:8px", span { class: "tag red", "Possible conflict" } }
                        div { class: "conf-res",
                            for hit in &view.conflict_hits { {crate::lawyer_dashboard::reports::conflict_hit(hit)} }
                        }
                    },
                }
            }
            {new_client_fields(view)}
            {new_entity_fields(view)}
            {attestation.render()}
        },
    )
}

/// The inline "New client": creates the client and comes back with them chosen. The handler pins the role to
/// `client`, so there is no role to get wrong.
fn new_client_fields(view: &ProjectNewView) -> Element {
    let q = &view.query;
    let fields = [
        Field::text("Name", "client_name", echoed(q.client_name.as_ref()))
            .required()
            .form(NEW_CLIENT_FORM),
        Field::email("Email", "client_email", echoed(q.client_email.as_ref()))
            .required()
            .help("The personal address the client will sign the engagement letter with.")
            .form(NEW_CLIENT_FORM),
    ];
    inline_create(
        "New client",
        "Create client",
        NEW_CLIENT_FORM,
        q.client_error.as_ref(),
        &fields,
    )
}

/// The inline "New entity": creates the entity and comes back with it chosen.
fn new_entity_fields(view: &ProjectNewView) -> Element {
    let q = &view.query;
    let choices = |blank: &str, list: &[IdChoice]| {
        std::iter::once(Choice::new("", blank))
            .chain(
                list.iter()
                    .map(|c| Choice::new(c.id.clone(), c.label.clone())),
            )
            .collect::<Vec<_>>()
    };
    let fields = [
        Field::text("Name", "entity_name", echoed(q.entity_name.as_ref()))
            .required()
            .form(NEW_ENTITY_FORM),
        Field::select(
            "Entity type",
            "entity_type_id",
            choices("Choose…", &view.entity_types),
            q.entity_type_id.clone().filter(|v| !v.is_empty()),
        )
        .required()
        .form(NEW_ENTITY_FORM),
        Field::select(
            "Jurisdiction",
            "jurisdiction_id",
            choices("Choose…", &view.jurisdictions),
            q.jurisdiction_id.clone().filter(|v| !v.is_empty()),
        )
        .required()
        .form(NEW_ENTITY_FORM),
    ];
    inline_create(
        "New entity",
        "Create entity",
        NEW_ENTITY_FORM,
        q.entity_error.as_ref(),
        &fields,
    )
}

/// A folded inline create: its fields post with `form`, which sits after the matter-open form.
fn inline_create(
    title: &str,
    submit: &str,
    form: &str,
    error: Option<&String>,
    fields: &[Field],
) -> Element {
    rsx! {
        details { class: "inline-create", open: error.is_some(),
            summary { class: "inline-create__summary", "{title}" }
            if let Some(error) = error {
                p { class: "nav-form-error", role: "alert", "{error}" }
            }
            for field in fields { {field.render()} }
            button { class: "nav-btn", r#type: "submit", form: "{form}", "{submit}" }
        }
    }
}

/// Step 2: the matter's name, its permanent code and the description.
fn matter_step(view: &ProjectNewView) -> Element {
    let q = &view.query;
    let name = Field::text("Name", "name", echoed(q.name.as_ref())).required();
    let code = Field::text("Project code", "code", echoed(q.code.as_ref()))
        .required()
        .placeholder("fractional-gc")
        .help(
            "Lowercase letters, digits, and single hyphens, starting and ending with a letter \
             or digit — no uppercase, no underscores, no spaces. The matter's page, the client's portal, \
             and the lawyer-only repository name all use that exact word. It is unique within the firm. \
             A later rename schedules the repository and folder move.",
        );
    let description = Field::textarea(
        "Description",
        "description",
        echoed(q.description.as_ref()),
        5,
    )
    .help(DESCRIPTION_HELP);
    step_card(
        "nm-matter",
        "Matter",
        "What it is called and what it is about",
        rsx! {
            {name.render()}
            {code.render()}
            div { class: "callout accent", style: "margin:0 0 12px", "The project code also names the matter’s calendar, its Slack channel and its repository." }
            {description.render()}
        },
    )
}

/// Step 3: the scope of services, and where the engagement letter goes out.
fn engagement_step(view: &ProjectNewView) -> Element {
    let scope = Field::textarea(
        "Scope of services",
        "scope_of_services",
        echoed(view.query.scope_of_services.as_ref()),
        3,
    )
    .help("Describes the work this retainer covers; rendered into the agreement.");
    step_card(
        "nm-engagement",
        "Engagement",
        "The work the retainer covers",
        rsx! {
            {scope.render()}
            div { class: "callout",
                "The engagement letter goes out from the matter once it is open: its page links to the retainer, which sends "
                "the letter through DocuSign to the client’s email. Drafts carry “/s/ DRAFT” on the attorney line until the "
                "attorney signs off."
            }
        },
    )
}

/// Step 4: what opening the matter sets up at once, and what the Nightly Project Update adds overnight.
fn setup_step() -> Element {
    let items = [
        (
            "The matter, its lead attorney and the client",
            "Both responsible people are recorded with the matter",
            "When you create",
        ),
        (
            "Conflict attestation",
            "Recorded with any findings that did not block the open",
            "When you create",
        ),
        (
            "Drive folder",
            "Shared with the client and the firm, where Drive is set up",
            "When you create",
        ),
        (
            "Matter calendar",
            "Named by the project code and shared with the participants",
            "Overnight",
        ),
        (
            "Private Slack channel",
            "Named by the project code",
            "Overnight",
        ),
        ("Git repository", "Named by the project code", "Overnight"),
    ];
    step_card(
        "nm-setup",
        "Setup",
        "What Navigator does for you",
        rsx! {
            ul { class: "pm-setup",
                for (title, detail, when) in items {
                    li {
                        span { class: "wait" }
                        div { b { style: "font-weight:550", "{title}" } div { class: "small muted", "{detail}" } }
                        span { class: "st small muted", "{when}" }
                    }
                }
            }
            p { class: "small muted", style: "margin:10px 0 0",
                "Overnight items come from the nightly matter update. The matter opens on its own page, where the engagement letter is the next step."
            }
        },
    )
}

/// The loaded page: the prototype's four steps on one page, one form opening the matter.
fn new_body(view: &ProjectNewView) -> Element {
    rsx! {
        document::Title { "New matter · Navigator" }
        div { class: "page-head",
            div {
                h1 { "New matter" }
                p { "Client, matter, engagement and setup in one place. Nothing is created until you press Create matter." }
            }
            div { class: "actions", a { class: "btn ghost", href: "/app/projects", "Cancel" } }
        }
        nav { class: "pm-stepper", "aria-label": "Steps",
            for (id, label) in STEPS {
                div { class: "on", a { href: "#{id}", style: "display:contents;color:inherit;text-decoration:none", span { "{label}" } } }
            }
        }
        if let Some(error) = view.query.error.as_ref() {
            div { class: "callout warn", role: "alert", style: "margin-bottom:16px", "{error}" }
        }
        form { id: "matter-open", class: "nav-form admin-form", method: "post", action: "/app/projects", "aria-label": "New matter",
            input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
            {client_step(view)}
            {matter_step(view)}
            {engagement_step(view)}
            {setup_step()}
            div { class: "card", div { class: "drawer-foot",
                a { class: "btn", href: "/app/projects", "Cancel" }
                span { class: "spacer" }
                button { class: "nav-btn nav-btn--primary", r#type: "submit", {crate::redesign::ic("plus")} "Create matter" }
            } }
        }
        form { id: NEW_CLIENT_FORM, method: "post", action: "/app/projects/new/client", "aria-label": "New client",
            input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
        }
        form { id: NEW_ENTITY_FORM, method: "post", action: "/app/projects/new/entity", "aria-label": "New entity",
            input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
        }
        form { id: CONFLICT_FORM, method: "get", action: "/app/projects/new", role: "search", "aria-label": "Conflicts check" }
    }
}

/// `/app/projects/new` — open a matter.
#[component]
pub fn LawyerProjectNew() -> Element {
    crate::workspace_page(
        get_project_new_form,
        "project-new",
        "Failed to load the form.",
        |view| {
            rsx! {
                document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
                document::Stylesheet { href: "{view.tokens_href}" }

                crate::redesign::AppShell { active: "Projects", path: crate::app_chrome::APP_PROJECTS_HREF,
                div { id: "project-new",
                    if view.found {
                        {new_body(&view)}
                    } else {
                        document::Title { "{view.firm_name} | Lawyer | Not found" }
                        h1 { "Not found" }
                        p { "No matter-open form is available at this address." }
                    }
                }
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{new_body, IdChoice, ProjectNewQuery, ProjectNewView};
    use crate::components::PersonChoice;
    use crate::people::ViewerRole;
    use crate::project_edit::EntityOption;

    const ENTITY_ID: &str = "00000000-0000-0000-0000-000000000001";
    const CLIENT_ID: &str = "00000000-0000-0000-0000-000000000002";
    const TYPE_ID: &str = "00000000-0000-0000-0000-000000000003";
    const JUR_ID: &str = "00000000-0000-0000-0000-000000000004";

    fn view(query: ProjectNewQuery) -> ProjectNewView {
        ProjectNewView {
            tokens_href: String::new(),
            firm_name: "Neon Law".to_string(),
            found: true,
            entities: vec![EntityOption {
                id: ENTITY_ID.to_string(),
                name: "Acme".to_string(),
            }],
            clients: vec![PersonChoice::new(
                CLIENT_ID,
                "Libra Client",
                "libra@example.com",
            )],
            entity_types: vec![IdChoice {
                id: TYPE_ID.to_string(),
                label: "LLC".to_string(),
            }],
            jurisdictions: vec![IdChoice {
                id: JUR_ID.to_string(),
                label: "Nevada (NV)".to_string(),
            }],
            csrf_token: "CSRF-TOKEN".to_string(),
            query,
            conflict_hits: Vec::new(),
            role: ViewerRole::Lawyer,
            logo: None,
        }
    }

    fn render(view: &ProjectNewView) -> String {
        dioxus_ssr::render_element(new_body(view))
    }

    #[test]
    fn the_open_form_targets_the_matter_route_with_every_required_field() {
        let html = render(&view(ProjectNewQuery::default()));
        assert!(html.contains(r#"action="/app/projects""#), "{html}");
        assert!(
            html.contains(r#"name="_csrf" value="CSRF-TOKEN""#),
            "{html}"
        );
        assert!(html.contains(r#"name="code""#), "{html}");
        assert!(html.contains(r#"name="entity_id""#), "{html}");
        assert!(html.contains(r#"name="client_dri_person_id""#), "{html}");
        assert!(html.contains(r#"name="scope_of_services""#), "{html}");
        // Every open is attested, and no status control is offered (a matter
        // always opens `open`; navigator#770).
        assert!(html.contains(r#"name="attestation""#), "{html}");
        assert!(!html.contains(r#"name="status""#), "{html}");
    }

    #[test]
    fn the_client_picker_displays_email_and_filters_by_name_or_email() {
        let html = render(&view(ProjectNewQuery::default()));
        assert!(
            html.contains(r#"name="client_dri_person_id_search""#),
            "{html}"
        );
        assert!(html.contains("Filter people"), "{html}");
        assert!(
            html.contains("Libra Client &#60;libra@example.com&#62;"),
            "{html}"
        );
    }

    /// The code field states the shape and that the code is unique within the firm.
    #[test]
    fn the_code_field_states_its_shape_and_that_the_code_is_unique_within_the_firm() {
        let html = render(&view(ProjectNewQuery::default()));

        for shape in ["Lowercase letters", "single hyphens", "no underscores"] {
            assert!(html.contains(shape), "the code's shape is unstated: {html}");
        }
        assert!(
            html.contains(
                "matter&#39;s page, the client&#39;s portal, and the lawyer-only repository name",
            ),
            "the field does not explain what the code names: {html}"
        );
        assert!(
            html.contains("unique within the firm"),
            "the field does not say the code is unique within the firm: {html}"
        );
        assert!(!html.contains("generated suffix"), "{html}");
        assert!(!html.contains("a1b2c3d4"), "{html}");
    }

    #[test]
    fn both_inline_creates_are_native_posts_with_no_htmx_and_no_bootstrap_modal() {
        let html = render(&view(ProjectNewQuery::default()));
        assert!(
            html.contains(r#"action="/app/projects/new/entity""#),
            "{html}"
        );
        assert!(
            html.contains(r#"action="/app/projects/new/client""#),
            "{html}"
        );
        assert!(html.contains(r#"name="entity_name""#), "{html}");
        assert!(html.contains(r#"name="client_email""#), "{html}");
        // The HTMX + Bootstrap modal machinery is gone.
        assert!(!html.contains("hx-"), "{html}");
        assert!(!html.contains("data-bs-"), "{html}");
        assert!(!html.contains("inline-create-modal"), "{html}");
        // Closed by default — the disclosure replaces the modal's hidden state.
        assert!(
            !html.contains("<details class=\"inline-create\" open"),
            "{html}"
        );
    }

    #[test]
    fn a_just_created_entity_and_client_come_back_preselected() {
        // The out-of-band `<select>` swap becomes a redirect naming the new
        // record; the picker must render it selected either way.
        let html = render(&view(ProjectNewQuery {
            entity: Some(ENTITY_ID.to_string()),
            client: Some(CLIENT_ID.to_string()),
            ..ProjectNewQuery::default()
        }));
        assert!(
            html.contains(&format!(r#"<option value="{ENTITY_ID}" selected"#)),
            "{html}"
        );
        assert!(
            html.contains(&format!(r#"<option value="{CLIENT_ID}" selected"#)),
            "{html}"
        );
    }

    #[test]
    fn a_refused_open_echoes_every_field_but_never_the_attestation() {
        let html = render(&view(ProjectNewQuery {
            error: Some(
                "Attest that you have checked for conflicts, and that either none prevent \
                 opening this Project or this Project is not legal advice."
                    .to_string(),
            ),
            name: Some("Unattested matter".to_string()),
            code: Some("matter-open-2".to_string()),
            entity_id: Some(ENTITY_ID.to_string()),
            description: Some("Scope narrative.".to_string()),
            client_dri_person_id: Some(CLIENT_ID.to_string()),
            scope_of_services: Some("Some work".to_string()),
            ..ProjectNewQuery::default()
        }));
        assert!(
            html.contains("Attest that you have checked for conflicts"),
            "{html}"
        );
        assert!(html.contains("not legal advice"), "{html}");
        assert!(html.contains(r#"value="Unattested matter""#), "{html}");
        assert!(html.contains(r#"value="matter-open-2""#), "{html}");
        assert!(html.contains("Scope narrative."), "{html}");
        assert!(html.contains("Some work"), "{html}");
        assert!(
            html.contains(&format!(r#"<option value="{CLIENT_ID}" selected"#)),
            "{html}"
        );
        // The attorney re-attests on the corrected submission, so the checkbox
        // never comes back ticked. Match the tag itself — the label prose also
        // says the attorney has checked for conflicts.
        let attestation = html
            .split("<input")
            .find(|frag| frag.contains(r#"name="attestation""#))
            .and_then(|frag| frag.split_once('>'))
            .map(|(tag, _)| tag.to_string())
            .expect("the attestation checkbox renders");
        assert!(!attestation.contains("checked"), "{attestation}");
    }

    #[test]
    fn a_refused_inline_create_reopens_its_disclosure_over_the_typed_values() {
        let html = render(&view(ProjectNewQuery {
            entity_error: Some("Pick a jurisdiction.".to_string()),
            entity_name: Some("Acme Holdings".to_string()),
            entity_type_id: Some(TYPE_ID.to_string()),
            jurisdiction_id: Some(String::new()),
            ..ProjectNewQuery::default()
        }));
        assert!(html.contains(">Pick a jurisdiction.<"), "{html}");
        assert!(html.contains(r#"value="Acme Holdings""#), "{html}");
        assert!(
            html.contains(&format!(r#"<option value="{TYPE_ID}" selected"#)),
            "{html}"
        );
        assert!(
            html.contains("<details class=\"inline-create\" open"),
            "{html}"
        );
    }

    /// Every Project is opened by a lawyer. The attestation still requires a
    /// conflict check; the second limb is the honest statement when the
    /// Project is not legal advice.
    #[test]
    fn the_open_form_attestation_covers_legal_and_non_legal_projects() {
        let html = render(&view(ProjectNewQuery::default()));
        assert!(html.contains("conflicts of interest"), "{html}");
        assert!(html.contains("not legal advice"), "{html}");
        assert!(html.contains(r#"name="attestation""#), "{html}");
        assert!(html.contains("required"), "{html}");
    }

    /// Every engagement is bespoke: the matter-open form opens a matter
    /// directly, carrying neither a service code nor a price.
    #[test]
    fn the_open_matter_form_asks_for_no_service_and_shows_no_price() {
        let html = render(&view(ProjectNewQuery::default()));
        assert!(!html.contains(r#"name="product_code""#), "{html}");
        assert!(!html.contains("pick the service"), "{html}");
        assert!(!html.contains('$'), "{html}");
    }

    #[test]
    fn every_form_on_the_page_meets_the_layer_one_a11y_invariants() {
        // The create form was covered by `views/tests/accessibility.rs`;
        // this is that gate, applied to all three Dioxus forms at once.
        let html = render(&view(ProjectNewQuery {
            error: Some("Pick an entity.".to_string()),
            entity_error: Some("Name is required.".to_string()),
            client_error: Some("That email is already in use.".to_string()),
            ..ProjectNewQuery::default()
        }));
        crate::components::assert_forms_accessible(&html, "project_new");
    }

    #[test]
    fn keeps_the_admin_form_e2e_hook() {
        // `server/tests/accessibility_e2e.rs` scopes axe to the first
        // `form.admin-form` on `/app/projects/new`; dropping the class times
        // the nightly deploy gate out.
        let html = render(&view(ProjectNewQuery::default()));
        assert!(html.contains("admin-form"), "{html}");
    }

    /// The prototype's retainer start: Client, Matter, Engagement and Setup, in that order, each a card the stepper
    /// links to.
    #[test]
    fn the_page_walks_the_prototypes_four_steps_in_order() {
        let html = render(&view(ProjectNewQuery::default()));
        assert!(html.contains("<h1>New matter</h1>"), "{html}");
        let at = |needle: &str| crate::test_text::position(&html, needle);
        let steps = [
            at(r#"id="nm-client""#),
            at(r#"id="nm-matter""#),
            at(r#"id="nm-engagement""#),
            at(r#"id="nm-setup""#),
        ];
        assert!(
            steps.windows(2).all(|w| w[0] < w[1]),
            "steps out of order: {html}"
        );
        for (href, label) in [
            ("#nm-client", "Client"),
            ("#nm-matter", "Matter"),
            ("#nm-engagement", "Engagement"),
            ("#nm-setup", "Setup"),
        ] {
            assert!(
                html.contains(&format!(r#"href="{href}""#)),
                "stepper link {href}: {html}"
            );
            assert!(
                html.contains(&format!("<span>{label}</span>")),
                "stepper label {label}: {html}"
            );
        }
    }

    /// One form opens the matter; the inline creates and the conflicts check are separate forms outside it, whose
    /// controls sit in the Client step and name their form, so no form is nested in another.
    #[test]
    fn every_matter_field_posts_with_the_one_open_form() {
        let html = render(&view(ProjectNewQuery::default()));
        let open = html
            .find(r#"<form id="matter-open""#)
            .expect("the open form");
        let close = open + html[open..].find("</form>").expect("closed");
        let form = &html[open..close];
        assert!(form.contains(r#"action="/app/projects""#), "{form}");
        for name in [
            "client_dri_person_id",
            "entity_id",
            "attestation",
            "name",
            "code",
            "description",
            "scope_of_services",
        ] {
            assert!(
                form.contains(&format!(r#"name="{name}""#)),
                "{name} outside the open form: {form}"
            );
        }
        assert!(form.contains("Create matter"), "{form}");
        for (id, field) in [
            ("nm-new-client", "client_email"),
            ("nm-new-entity", "entity_name"),
            ("nm-conflict", "conflict"),
        ] {
            assert!(
                html[close..].contains(&format!(r#"id="{id}""#)),
                "{id} must follow the open form: {html}"
            );
            assert!(
                html.contains(&format!(r#"form="{id}""#)),
                "{field} must name {id}: {html}"
            );
        }
        assert!(!form[1..].contains("<form"), "a nested form: {form}");
    }

    #[test]
    fn the_conflicts_check_lists_each_name_found_on_a_matter() {
        let mut v = view(ProjectNewQuery {
            conflict: Some("Doe".into()),
            ..ProjectNewQuery::default()
        });
        v.conflict_hits = vec![crate::lawyer_dashboard::reports::ConflictHit {
            name: "Dana Doe".into(),
            role: "Opposing party".into(),
            side: "other-side".into(),
            code: "menon-divorce-nv".into(),
        }];
        let html = render(&v);
        assert!(
            html.contains(r#"method="get""#) && html.contains(r#"action="/app/projects/new""#),
            "{html}"
        );
        assert!(html.contains(r#"value="Doe""#), "{html}");
        assert!(html.contains("Dana Doe"), "{html}");
        assert!(
            html.contains(r#"href="/app/projects/menon-divorce-nv/contacts""#),
            "{html}"
        );
        assert!(html.contains("Possible conflict"), "{html}");

        v.conflict_hits.clear();
        let clear = render(&v);
        assert!(clear.contains("No conflicts"), "{clear}");
    }

    /// Setup says what opening does at once and what the Nightly Project Update adds overnight; nothing is promised
    /// that Navigator does not do.
    #[test]
    fn setup_names_what_opening_creates_now_and_overnight() {
        let html = render(&view(ProjectNewQuery::default()));
        for text in [
            "When you create",
            "Overnight",
            "Drive folder",
            "Matter calendar",
            "Private Slack channel",
            "Git repository",
        ] {
            assert!(html.contains(text), "missing {text}: {html}");
        }
    }

    /// A client is shown no form at all; a lawyer's conflict check names the contact and the matter it is on.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn the_form_is_withheld_from_a_client_and_checks_conflicts_for_a_lawyer() {
        use crate::workspace_agenda::server_harness::serve;
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "project-new").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Conflict matter").await;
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
            let load = |role: ViewerRole, query: &'static str| {
                serve(
                    role,
                    Some(lawyer),
                    query,
                    db.clone(),
                    super::get_project_new_form(),
                )
            };
            let hidden = load(ViewerRole::Client, "").await.unwrap();
            assert!(!hidden.found);
            assert!(hidden.entities.is_empty() && hidden.csrf_token.is_empty());
            let checked = load(ViewerRole::Admin, "conflict=sample").await.unwrap();
            assert!(checked.found);
            assert_eq!(checked.csrf_token, "synthetic-csrf");
            assert_eq!(checked.conflict_hits.len(), 1);
            assert_eq!(checked.conflict_hits[0].name, "Sample Contact");
            assert_eq!(checked.conflict_hits[0].code, matter.code);
            let blank = load(ViewerRole::Admin, "conflict=%20").await.unwrap();
            assert!(blank.found && blank.conflict_hits.is_empty());
            for (role, shown) in [
                (ViewerRole::Admin, "id=\"project-new\""),
                (
                    ViewerRole::Client,
                    "No matter-open form is available at this address.",
                ),
            ] {
                let page = super::LawyerProjectNew;
                let html = crate::workspace_agenda::server_harness::render_page(
                    page,
                    role,
                    lawyer,
                    db.clone(),
                );
                let html = html.await;
                assert!(html.contains(shown), "{role:?}: {html}");
                assert_eq!(html.contains("Conflicts check"), role == ViewerRole::Admin);
            }
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            for table in ["entity", "person", "entity_type", "jurisdiction"] {
                store::test_support::hide_table(&pg, table).await;
                assert!(load(ViewerRole::Admin, "").await.is_err());
                store::test_support::restore_table(&pg, table).await;
            }
        })
        .await;
    }
}
