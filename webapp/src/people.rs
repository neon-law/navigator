//! The admin console people directory as a Dioxus component (#355 Tranche 1 /
//! #641) — the one browser surface that lists and edits a Person.
//!
//! The first Dioxus page to consume server-side data. [`list_admin_people`] is
//! a Dioxus **server function**: its body runs in the `web` process (the
//! `#[server]` macro compiles the body only for the server target and generates
//! an HTTP stub for the wasm client). It parses the request's JSON:API
//! `filter[...]`, `sort`, and `page[...]` parameters
//! ([`store::listing::ListParams`]) and reads one page of the shared
//! `store` directory. During SSR [`use_server_future`] resolves it so the
//! page's rows are in the server-rendered HTML — readable before hydration —
//! with the sort and page links as real anchors that work pre-hydration and
//! for crawlers.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// The people list's own query parameter beside the JSON:API list members
/// [`store::firms::PEOPLE_DIRECTORY`] advertises.
#[derive(Deserialize, Default)]
pub struct PeopleQuery {
    /// The `?error=` flash the admin surface's `POST /app/admin/people/{id}/delete`
    /// sets when the command blocks a delete (the bootstrap Owner, or a non-client
    /// record), redirecting back to the list. Surfaced above the table so the
    /// admin sees why the record survived.
    #[serde(default)]
    pub error: Option<String>,
}

/// One person row, in a shape that crosses the server→client boundary (plain,
/// `wasm`-safe fields — no `store`/`SeaORM` types leak into the client build).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct PersonRow {
    pub id: String,
    pub name: String,
    pub email: String,
    pub role: String,
    /// The row may be deleted — a client record that is not the bootstrap Owner
    /// (the command blocks deleting privileged roles and the bootstrap Owner). Only set on
    /// the admin surface, which shows the Delete action.
    #[serde(default)]
    pub can_delete: bool,
    /// The Firms this person holds a `person_firm_role` membership on
    /// (ENG-494), by name, in membership order. Empty for a Client, who
    /// reaches a matter through `person_project_role` rather than firm
    /// membership, and for anyone with no membership at all.
    #[serde(default)]
    pub firms: Vec<String>,
}

/// The signed-in viewer's system tier. `web` derives it from the request
/// session and injects it (see `portal::dioxus_app::people_router`) so the
/// server-rendered page can show the same role-appropriate lawyer nav chrome the
/// `PageLayout` carried. Plain and wasm-safe so it also crosses to the
/// client and hydration re-renders identical nav markup.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewerRole {
    Owner,
    Admin,
    Lawyer,
    Clerk,
    #[default]
    Client,
}

impl ViewerRole {
    /// The lawyer tiers that reach the `/app/lawyer` workspace.
    /// mirroring `store::persons::Role::is_lawyer_tier`.
    #[must_use]
    pub fn is_lawyer_tier(self) -> bool {
        matches!(self, Self::Owner | Self::Admin | Self::Lawyer)
    }

    #[must_use]
    pub fn is_admin_tier(self) -> bool {
        matches!(self, Self::Owner | Self::Admin)
    }

    #[must_use]
    pub fn is_owner(self) -> bool {
        matches!(self, Self::Owner)
    }

    /// Every tier that works for the firm — the four roles seeded from a firm
    /// domain, with `client` the one authenticated tier outside it.
    ///
    /// Wider than [`is_lawyer_tier`](Self::is_lawyer_tier) by exactly `Clerk`,
    /// and it must stay that way: a supervised non-lawyer belongs to the firm
    /// without holding legal authority. Use this only for surfaces where the
    /// question is "does this person work here" — operating the product — never
    /// for legal work, which is `is_lawyer_tier`'s question.
    #[must_use]
    pub fn is_firm_tier(self) -> bool {
        !matches!(self, Self::Client)
    }

    #[must_use]
    pub const fn authority_rank(self) -> u8 {
        match self {
            Self::Owner => 4,
            Self::Admin => 3,
            Self::Lawyer => 2,
            Self::Clerk => 1,
            Self::Client => 0,
        }
    }
}

/// The list's base path — the sort-link anchors and the "Add person" href hang
/// off it.
pub const LIST_PATH: &str = "/app/admin/people";
/// The "Add person" destination.
pub const NEW_HREF: &str = "/app/admin/people/new";
/// The detail path base for the per-row Edit / Delete routes.
pub const DETAIL_PATH: &str = "/app/admin/people";

/// The rendered people view: the rows, the active sort/filter state the
/// component needs to build the sort-link anchors, and the viewer's role for
/// the nav chrome.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct PeopleView {
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    pub rows: Vec<PersonRow>,
    pub sort: String,
    pub filter_name: String,
    pub filter_email: String,
    #[serde(default)]
    pub search: String,
    /// Listing former members (deactivated people) instead of current ones: `filter[status]=former`.
    #[serde(default)]
    pub former: bool,
    pub role: ViewerRole,
    /// The `?error=` flash surfaced above the table — set when the delete route
    /// redirects back after the command blocked a delete (the bootstrap Owner,
    /// or a non-client record). `None` on a plain visit.
    #[serde(default)]
    pub error: Option<String>,
    /// The session CSRF token for the per-row Delete form.
    #[serde(default)]
    pub csrf_token: String,
    /// The deploy's firm name, for the document title. Resolved from the
    /// request-scoped branding rather than written into the copy, so a
    /// white-label deploy's tab reads its own name.
    #[serde(default)]
    pub firm_name: String,
    /// Rows skipped (`page[offset]`).
    #[serde(default)]
    pub offset: u64,
    /// People matching the filters, including other pages.
    #[serde(default)]
    pub total_rows: u64,
    /// Rows on one page.
    #[serde(default)]
    pub page_size: u32,
}

/// Fetch the people directory for the **admin console** (`/app/admin/people`):
/// refuse non-admin, read the injected CSRF token, and compute each row's
/// delete eligibility (only client records that are not the bootstrap Owner),
/// so the admin surface renders the per-row action column.
#[server]
pub async fn list_admin_people() -> Result<PeopleView, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(list_admin_people_data())).await
}

#[cfg(feature = "server")]
async fn list_admin_people_data() -> Result<PeopleView, ServerFnError> {
    let axum::extract::Query(query) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<PeopleQuery>, _>()
            .await?;
    let axum::extract::RawQuery(raw) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::RawQuery, _>().await?;
    // The blocked-delete flash the `POST /app/admin/people/{id}/delete` route sets
    // when the command refuses the delete; surfaced above the table.
    let error = query.error.filter(|message| !message.is_empty());
    // The route's pre-handler has already answered a refused request with 400.
    let mut params = store::listing::ListParams::parse(
        raw.as_deref().unwrap_or(""),
        &store::firms::PEOPLE_DIRECTORY,
    )
    .map_err(|e| ServerFnError::new(e.to_string()))?;
    if params.cursor.is_none() {
        params.offset = Some(params.offset.unwrap_or(0));
    }
    let sort = params.sort_param();
    let filter_name = params.filter("name").to_string();
    let filter_email = params.filter("email").to_string();
    let search = params.filter("search").to_string();

    // Defense in depth: the admin console is admin-only. `require_admin` reads
    // the injected tier and commits a real 403 for a non-admin (the status the
    // `admin_gate` returned), before the query runs.
    let role = crate::admin_listing::require_admin().await?;
    let csrf_token = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::csrf::CsrfToken>,
        _,
    >()
    .await
    .map(|axum::Extension(token)| token.0)
    .unwrap_or_default();
    let crate::person_show::BootstrapOwnerEmail(bootstrap_owner_email) =
        dioxus_fullstack_core::FullstackContext::extract::<
            axum::Extension<crate::person_show::BootstrapOwnerEmail>,
            _,
        >()
        .await
        .map(|axum::Extension(email)| email)
        .unwrap_or_default();

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let mut scope = store::firms::DirectoryScope::Everyone;
    if role == ViewerRole::Admin {
        let crate::portal_project_list::PersonId(person_id) =
            dioxus_fullstack_core::FullstackContext::extract::<
                axum::Extension<crate::portal_project_list::PersonId>,
                _,
            >()
            .await
            .map(|axum::Extension(id)| id)
            .unwrap_or_default();
        let Some(viewer_id) = person_id
            .as_deref()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
        else {
            return Ok(PeopleView {
                tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
                firm_name: crate::app_chrome::firm_name_from_context().await,
                rows: Vec::new(),
                sort,
                filter_name,
                filter_email,
                search,
                former: params.filter("status") == "former",
                role,
                error,
                csrf_token,
                offset: 0,
                total_rows: 0,
                page_size: 0,
            });
        };
        scope = store::firms::DirectoryScope::VisibleTo {
            role: store::persons::Role::Admin,
            person_id: Some(viewer_id),
        };
    }

    // One page per request — never the whole directory, and never a
    // membership lookup per row.
    let page = store::firms::people_directory(&application_store, &params, scope)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    let total_rows = page.total.unwrap_or(0);
    let (offset, _, _) = crate::components::pagination::position(
        params.offset.unwrap_or(0),
        u64::from(params.size),
        total_rows,
    );

    let rows = page
        .items
        .into_iter()
        .map(|entry| person_row(entry, bootstrap_owner_email.as_deref()))
        .collect();

    Ok(PeopleView {
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        rows,
        sort,
        filter_name,
        filter_email,
        search,
        former: params.filter("status") == "former",
        role,
        error,
        csrf_token,
        offset,
        total_rows,
        page_size: params.size,
    })
}

/// One directory entry as a table row, with its delete eligibility: the
/// command blocks deleting privileged roles and the bootstrap Owner.
#[cfg(feature = "server")]
fn person_row(
    entry: store::firms::DirectoryEntry,
    bootstrap_owner_email: Option<&str>,
) -> PersonRow {
    let store::firms::DirectoryEntry {
        person: p,
        firm_names,
    } = entry;
    let is_client = p.role == store::persons::Role::Client;
    let is_bootstrap_owner =
        bootstrap_owner_email.is_some_and(|configured| configured.eq_ignore_ascii_case(&p.email));
    PersonRow {
        id: p.id.to_string(),
        name: p.name,
        email: p.email,
        role: p.role.as_str().to_string(),
        can_delete: is_client && !is_bootstrap_owner,
        firms: firm_names,
    }
}

impl PeopleView {
    fn filters(&self) -> Vec<(&'static str, &str)> {
        [
            ("filter[name]", self.filter_name.as_str()),
            ("filter[email]", self.filter_email.as_str()),
            ("filter[search]", self.search.as_str()),
            ("filter[status]", if self.former { "former" } else { "" }),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .collect()
    }

    /// Switch to the first page of the new sort with the same filters.
    fn sort_href(&self, column: &str) -> String {
        use std::fmt::Write as _;

        let mut href = format!("{LIST_PATH}?");
        for (name, value) in self.filters() {
            let _ = write!(href, "{name}={}&", encode(value));
        }
        let direction = if self.sort == column { "-" } else { "" };
        let _ = write!(href, "sort={direction}{column}");
        href
    }
}

/// Map a `store::entity::Role` token (as produced by `Role::as_str()`:
/// `owner`, `admin`, `lawyer`, `clerk`, `client`) to the user-facing directory
/// label, mirroring the lawyer directory's `role_label`
/// (`views::pages::admin::people`) so the migrated page keeps the same visible
/// role text instead of exposing internal tokens. The lawyer UI is English by
/// policy, so the labels are the `views/locales/en/people.yml` values inline;
/// an unknown token falls back to the `Client` label, matching the page.
fn role_label(role: &str) -> &'static str {
    match role {
        "owner" => "Owner",
        "admin" => "Admin",
        "lawyer" => "Lawyer (lawyer)",
        "clerk" => "Clerk (non-lawyer)",
        _ => "Client",
    }
}

/// Minimal percent-encoding for query-parameter values — enough for names and
/// emails, dependency-free so it compiles for the wasm client too.
pub(crate) fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "%20".to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// The admin console people directory (`/app/admin/people`) — the same sortable list
/// with a per-row action column (Edit / Delete). Resolves the
/// admin server function and renders through the shared [`render_people`].
#[component]
pub fn AdminPeople() -> Element {
    let resource = use_server_future(list_admin_people)?;
    render_people(&resource)
}

/// Render the resolved people directory: a sortable table (the sort headers are
/// real anchors carrying the `?sort=` toggle, working pre-hydration) with the
/// per-row action column — a native Edit link plus a Delete `POST` form.
fn render_people(resource: &Resource<Result<PeopleView, ServerFnError>>) -> Element {
    // Clone the view out of the read guard before rendering so the borrow does
    // not outlive it (the `rsx!` output escapes this scope).
    let view = match &*resource.read() {
        Some(Ok(view)) => Some(view.clone()),
        Some(Err(_)) => {
            return rsx! {
                main { id: "admin-people", p { "Failed to load people." } }
            }
        }
        None => None,
    };

    match view {
        Some(view) => {
            let name_href = view.sort_href("name");
            let email_href = view.sort_href("email");
            let filters = view.filters();
            let is_filtered = filters.iter().any(|(name, _)| *name != "filter[status]");
            let clear_href = if view.former {
                "/app/admin/people?filter%5Bstatus%5D=former"
            } else {
                LIST_PATH
            };
            let error = view.error.clone();
            let title = format!("{} | Admin | People", view.firm_name);
            rsx! {
                    document::Title { "{title}" }
                    document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
                    document::Stylesheet { href: "{view.tokens_href}" }
                    crate::redesign::AppShell { active: "Admin", path: crate::app_chrome::APP_ADMIN_HREF,
                    div { id: "admin-people", tabindex: "-1",
                        h1 { if view.former { "Former members" } else { "People" } }
                        p {
                            a { class: "nav-btn nav-btn--primary people-new", href: "{NEW_HREF}", "Add person" }
                            " "
                            if view.former {
                                a { class: "nav-btn nav-btn--secondary", href: "{LIST_PATH}", "Back to current people" }
                            } else {
                                a { class: "nav-btn nav-btn--secondary", href: "{LIST_PATH}?filter%5Bstatus%5D=former", "Former members" }
                            }
                            " "
                            a { class: "nav-btn nav-btn--secondary", href: crate::billing_pages::RATES_PATH, "Rates" }
                        }
                        if let Some(error) = error.as_ref() {
                            p { class: "nav-form-error", role: "alert", "{error}" }
                        }
                        form { class: "filters", method: "get", action: LIST_PATH, role: "search", "aria-label": "People",
                            input { r#type: "hidden", name: "sort", value: "{view.sort}" }
                            for (name, value) in filters.iter().filter(|(name, _)| *name != "filter[search]") {
                                input { r#type: "hidden", name: "{name}", value: "{value}" }
                            }
                            input { class: "field search-in", r#type: "search", name: "filter[search]", value: "{view.search}",
                                placeholder: "Name or email", "aria-label": "Search people" }
                            button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Search" }
                            if is_filtered {
                                a { class: "nav-link", href: "{clear_href}", "Clear search" }
                            }
                        }
                        div { class: "nav-table-wrap",
                            table { class: "nav-table",
                                thead {
                                    tr {
                                        th { a { class: "sort-name", href: "{name_href}", "Name" } }
                                        th { a { class: "sort-email", href: "{email_href}", "Email" } }
                                        th { "Role" }
                                        th { "Firms" }
                                        th { "" }
                                    }
                                }
                                tbody {
                                    if view.rows.is_empty() {
                                        tr {
                                            td { class: "people-empty", colspan: "5",
                                                if is_filtered {
                                                    "No people match your search."
                                                } else {
                                                    "No people yet."
                                                }
                                            }
                                        }
                                    }
                                    for row in view.rows.iter().cloned() {
                                        tr { class: "person-row", key: "{row.id}",
                                            td { class: "person-name", "{row.name}" }
                                            td { class: "person-email", "{row.email}" }
                                            td { class: "person-role", {role_label(&row.role)} }
                                            td { class: "person-firms",
                                                if row.firms.is_empty() {
                                                    span { class: "nav-muted", "—" }
                                                } else {
                                                    "{row.firms.join(\", \")}"
                                                }
                                            }
                                            td { class: "person-actions",
                                                {person_row_actions(&view.csrf_token, &row)}
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        {people_pager(&view)}
                    }
            }
                }
        }
        None => rsx! {
            main { id: "admin-people", p { "Loading…" } }
        },
    }
}

/// Page X of Y and the row offset. An empty directory still names offset 0
/// when the table is on screen; a directory with no rows omits the strip.
fn people_pager(view: &PeopleView) -> Element {
    if view.total_rows == 0 && view.rows.is_empty() {
        return rsx! {};
    }
    let mut extra = vec![("sort".to_string(), view.sort.clone())];
    extra.extend(
        view.filters()
            .into_iter()
            .map(|(name, value)| (name.to_string(), value.to_string())),
    );
    if view.page_size > 0 && view.page_size != store_default_page_size() {
        extra.push(("page[size]".to_string(), view.page_size.to_string()));
    }
    let (_, current, total_pages) = crate::components::pagination::position(
        view.offset,
        u64::from(view.page_size.max(1)),
        view.total_rows,
    );
    rsx! {
        crate::components::Pagination {
            current: u32::try_from(current).unwrap_or(u32::MAX),
            total: u32::try_from(total_pages).unwrap_or(u32::MAX),
            page_size: view.page_size.max(1),
            base_path: LIST_PATH.to_string(),
            extra_query: extra,
        }
    }
}

/// The directory's default page size. Kept here so the pager omits `page[size]`
/// when the caller left it at the default, without pulling the store into the
/// client bundle's component tree beyond this number.
fn store_default_page_size() -> u32 {
    50
}

/// The admin console's per-row action cell: the Edit link (always), then — for a
/// deletable client that is not the bootstrap Owner — a native Delete `POST`
/// form. Native forms so they work pre-hydration; the row used an
/// `hx-delete` button.
fn person_row_actions(csrf_token: &str, row: &PersonRow) -> Element {
    let edit_href = format!("{DETAIL_PATH}/{}/edit", row.id);
    let delete_action = format!("{DETAIL_PATH}/{}/delete", row.id);
    rsx! {
        span { class: "row-actions",
            a { class: "nav-link", href: "{edit_href}", "Edit" }
            if row.can_delete {
                form { class: "row-action", method: "post", action: "{delete_action}",
                    "aria-label": "Delete {row.name}",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf_token}" }
                    button { class: "nav-btn nav-btn--danger", r#type: "submit", "Delete" }
                }
            }
        }
    }
}
