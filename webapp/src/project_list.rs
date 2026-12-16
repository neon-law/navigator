//! The firm-side projects list at `/app/projects`: every matter the reader
//! may reach, as code, name, Brand, and status.
//!
//! The list carries only what a reader scans for. Entity, dates, and the last
//! commit live on the matter's show page at `/app/projects/{code}`, which is
//! where every row links.
//!
//! A Lawyer sees the matters they participate in firm-side. An Admin also
//! sees every matter in a Firm they administer, including one nobody is on
//! yet, and an Owner sees every matter (see [`accessible_projects`]).
//!
//! Listing a matter is not opening it. Every firm tier needs a firm-side
//! participation row to open the matter surface at `/app/projects/{code}`.
//!
//! Status is the matter-lifecycle pill (`store::projects::matter_lifecycle`):
//! `open`, `pitch`, `active`, or `closed`, with an archived matter reading `closed`.
//! The `?status=` filter is a multi-select over those three, comma-separated;
//! with no `?status=` the list shows `pitch` and `active`. The `?brand=`
//! filter is a multi-select over the brand keys among the viewer's matters,
//! comma-separated; with no `?brand=` every brand shows.
//!
//! `?sort=` orders the rows by `name`, `code`, `brand`, `status`, `lead`, `next` (the default) or `tasks`; a leading
//! `-` descends. Each column header links to its own sort and flips the direction when it already holds it.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;
#[cfg(feature = "server")]
use crate::portal_project_list::PersonId;

/// Every status the filter offers, in lifecycle order.
pub const PROJECT_STATUSES: [&str; 4] = ["open", "pitch", "active", "closed"];

/// The statuses selected when the request names none.
pub const DEFAULT_PROJECT_STATUSES: [&str; 3] = ["open", "pitch", "active"];

/// The `?status=` value that selects no status. Any value the filter does
/// not offer selects nothing, so this one only needs to be stable.
const NO_STATUS: &str = "none";

/// One Brand the filter row offers: its registry key (the `?brand=` value)
/// and its display name.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct BrandFacet {
    pub key: String,
    pub name: String,
}

/// One active label offered by a visible Project.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LabelFacet {
    pub category: String,
    pub name: String,
    pub id: String,
}

/// One matter row, in a wasm-safe shape (plain fields — no `store` types cross
/// to the client build).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub code: String,
    pub name: String,
    /// The Brand's display name, or the raw key when no `brand` row matches.
    pub brand_name: String,
    #[serde(default)]
    pub labels: Vec<LabelFacet>,
    /// `store::projects::MatterLifecycle::class()` — the pill's CSS class.
    pub lifecycle_class: String,
    /// `store::projects::MatterLifecycle::label()` — the status the filter
    /// matches and the pill's text, so the state never rests on colour alone.
    pub lifecycle_label: String,
    /// `store::projects::MatterLifecycle::title()` — the hover and assistive
    /// text stating what the pill did and did not verify.
    pub lifecycle_title: String,
    /// The first lawyer DRI's name: the matter's lead.
    #[serde(default)]
    pub lead: Option<String>,
    /// The lead's profile photo (`/app/people/{id}/avatar`), when they have one; the initials show otherwise.
    #[serde(default)]
    pub lead_avatar: Option<String>,
    /// Whether the viewer works on this matter (holds a participation row).
    #[serde(default)]
    pub mine: bool,
    /// Whether the viewer has starred it.
    #[serde(default)]
    pub starred: bool,
    /// The earliest open deadline: its name and day.
    #[serde(default)]
    pub next_deadline: Option<(String, chrono::NaiveDate)>,
    /// Tasks not yet done.
    #[serde(default)]
    pub open_tasks: usize,
    /// For a closed matter, its Closeout Checks: billing settled, then testimonial on file.
    #[serde(default)]
    pub closeout: Option<(bool, bool)>,
    /// What still holds billing open, for the check's hover text.
    #[serde(default)]
    pub billing_open: Vec<String>,
}

/// The rendered projects list.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProjectListView {
    #[serde(default)]
    pub firm: Option<uuid::Uuid>,
    pub rows: Vec<ProjectRow>,
    pub sort: String,
    pub role: ViewerRole,
    /// The selected statuses, in [`PROJECT_STATUSES`] order.
    pub statuses: Vec<String>,
    /// The brand keys selected by `?brand=`, lowercased; empty when every
    /// brand shows.
    #[serde(default)]
    pub brands: Vec<String>,
    /// The brand facets the filter row offers: every brand key among the
    /// viewer's matters, with its resolved display name.
    #[serde(default)]
    pub brand_facets: Vec<BrandFacet>,
    #[serde(default)]
    pub label_facets: Vec<LabelFacet>,
    #[serde(default)]
    pub labels: Vec<String>,
    /// The deploy's brand mark for the navbar.
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    /// The resolved brand's tokens stylesheet href.
    #[serde(default)]
    pub tokens_href: String,
    /// The `?error=` flash a refused matter delete redirects back with.
    #[serde(default)]
    pub error: Option<String>,
    /// The deploy's firm name, for the document title.
    #[serde(default)]
    pub firm_name: String,
    /// The saved view: `mine`, `active`, `pitch`, `closed`, `starred`, or `custom` for a `?status=` link.
    #[serde(default)]
    pub view: String,
    /// The search box.
    #[serde(default)]
    pub term: String,
    #[serde(default)]
    pub csrf: String,
    /// The sidebar's counts over every matter the viewer can see, before this page's filters.
    #[serde(default)]
    pub(crate) counts: crate::workspace_agenda::Counts,
    #[serde(default)]
    pub today: Option<chrono::NaiveDate>,
    #[serde(default)]
    pub shell_person: Option<crate::redesign::ShellPerson>,
}

/// The projects list query.
#[derive(Deserialize, Default)]
pub struct ProjectListQuery {
    pub firm: Option<uuid::Uuid>,
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub brand: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub term: Option<String>,
}

/// The saved views the Matters page offers, as the prototype names them.
pub const MATTER_VIEWS: [(&str, &str); 5] = [
    ("mine", "My matters"),
    ("active", "All active"),
    ("pitch", "Pitches"),
    ("closed", "Closed"),
    ("starred", "Starred"),
];

/// Whether a row belongs in `view`; `custom` keeps the `?status=` selection.
#[cfg(feature = "server")]
fn in_view(row: &ProjectRow, view: &str, statuses: &[String]) -> bool {
    let status = row.lifecycle_label.as_str();
    match view {
        "mine" => row.mine && status != "closed",
        "active" => matches!(status, "open" | "active"),
        "pitch" | "closed" => status == view,
        "starred" => row.starred,
        _ => statuses.iter().any(|s| s == status),
    }
}

/// Whether a row matches the search box: code, name, brand or any label.
#[cfg(feature = "server")]
fn matches_term(row: &ProjectRow, term: &str) -> bool {
    let term = term.trim().to_lowercase();
    term.is_empty()
        || std::iter::once(row.code.as_str())
            .chain([row.name.as_str(), row.brand_name.as_str()])
            .chain(row.labels.iter().map(|l| l.name.as_str()))
            .any(|text| text.to_lowercase().contains(&term))
}

/// The statuses a `?status=` value selects, in [`PROJECT_STATUSES`] order.
#[must_use]
pub fn selected_statuses(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return DEFAULT_PROJECT_STATUSES.map(str::to_string).to_vec();
    };
    PROJECT_STATUSES
        .iter()
        .filter(|status| {
            raw.split(',')
                .any(|value| value.trim().eq_ignore_ascii_case(status))
        })
        .map(|status| (*status).to_string())
        .collect()
}

/// The query pairs that carry `selected`: none for the default selection.
fn status_query(selected: &[String]) -> Vec<(String, String)> {
    if selected
        .iter()
        .map(String::as_str)
        .eq(DEFAULT_PROJECT_STATUSES)
    {
        Vec::new()
    } else if selected.is_empty() {
        vec![("status".to_string(), NO_STATUS.to_string())]
    } else {
        vec![("status".to_string(), selected.join(","))]
    }
}

/// Parse the selected keys of a comma-separated filter.
#[must_use]
pub fn selected_filter_keys(raw: Option<&str>) -> Vec<String> {
    let mut selected: Vec<String> = Vec::new();
    for value in raw.unwrap_or_default().split(',') {
        let key = value.trim().to_lowercase();
        if !key.is_empty() && !selected.contains(&key) {
            selected.push(key);
        }
    }
    selected
}

/// `selected` with `key` added or removed.
fn toggle_key(selected: &[String], key: &str) -> Vec<String> {
    let mut next = selected.to_vec();
    match next.iter().position(|candidate| candidate == key) {
        Some(position) => {
            next.remove(position);
        }
        None => next.push(key.to_lowercase()),
    }
    next
}

/// The query pairs that carry the brand filter: none while every brand shows.
fn brand_query(selected: &[String]) -> Vec<(String, String)> {
    if selected.is_empty() {
        Vec::new()
    } else {
        vec![("brand".to_string(), selected.join(","))]
    }
}

/// Filter query pairs preserved by sort links and filter toggles.
fn filters_query(
    statuses: &[String],
    brands: &[String],
    labels: &[String],
) -> Vec<(String, String)> {
    let mut pairs = status_query(statuses);
    pairs.extend(brand_query(brands));
    if !labels.is_empty() {
        pairs.push(("label".to_string(), labels.join(",")));
    }
    pairs
}

/// The list's href for `query`, keeping the current sort.
fn list_href(sort: &str, query: &[(String, String)]) -> String {
    if query.is_empty() && sort.is_empty() {
        "/app/projects".to_string()
    } else {
        crate::components::data_table::sort_href("/app/projects", sort, query)
    }
}

/// Commit a `500` before failing the loader, so an unavailable directory is a
/// server error rather than a `200` with an error body.
#[cfg(feature = "server")]
fn loader_error(e: impl std::fmt::Display) -> ServerFnError {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        None,
    );
    ServerFnError::new(e.to_string())
}

/// A matter's next deadline date for sorting; a matter with none sorts last.
#[cfg(feature = "server")]
fn next_due(row: &ProjectRow) -> chrono::NaiveDate {
    row.next_deadline
        .as_ref()
        .map_or(chrono::NaiveDate::MAX, |d| d.1)
}

/// Parse a JSON:API `sort` value into `(key, descending)` pairs.
#[cfg(feature = "server")]
fn parse_sort(raw: &str) -> Vec<(String, bool)> {
    raw.split(',')
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && *segment != "-")
        .map(|segment| match segment.strip_prefix('-') {
            Some(key) => (key.to_string(), true),
            None => (segment.to_string(), false),
        })
        .collect()
}

/// One composite comparator: the first requested `?sort=` field is primary
/// and later fields only break ties (the JSON:API `SortSpec` contract).
#[cfg(feature = "server")]
fn sort_rows(rows: &mut [ProjectRow], parsed: &[(String, bool)]) {
    rows.sort_by(|a, b| {
        parsed
            .iter()
            .fold(std::cmp::Ordering::Equal, |acc, (key, descending)| {
                acc.then_with(|| {
                    let ordering = match key.as_str() {
                        "code" => a.code.cmp(&b.code),
                        "name" => a.name.cmp(&b.name),
                        "status" => a.lifecycle_label.cmp(&b.lifecycle_label),
                        "brand" => a.brand_name.cmp(&b.brand_name),
                        // A matter with no lead goes last.
                        "lead" => a
                            .lead
                            .is_none()
                            .cmp(&b.lead.is_none())
                            .then_with(|| a.lead.cmp(&b.lead)),
                        "tasks" => a.open_tasks.cmp(&b.open_tasks),
                        // Soonest next deadline first; a matter with none goes last.
                        "next" => next_due(a)
                            .cmp(&next_due(b))
                            .then_with(|| a.name.cmp(&b.name)),
                        _ => std::cmp::Ordering::Equal,
                    };
                    if *descending {
                        ordering.reverse()
                    } else {
                        ordering
                    }
                })
            })
    });
}

/// Build one row. An archived matter is as finished as a closed one, so it
/// reads `closed`.
#[cfg(feature = "server")]
fn project_row(
    brand_name: String,
    m: store::projects::Project,
    has_engagement: bool,
    has_closing: bool,
    labels: Vec<LabelFacet>,
) -> ProjectRow {
    let status = if m.status.eq_ignore_ascii_case("archived") {
        "closed"
    } else {
        m.status.as_str()
    };
    let (missing_onboarding, missing_offboarding_letter) =
        store::projects::matter_flags(has_engagement, status, has_closing);
    let lifecycle = store::projects::project_lifecycle(
        &m.code,
        status,
        missing_onboarding,
        missing_offboarding_letter,
    );
    ProjectRow {
        brand_name,
        labels,
        code: m.code,
        name: m.name,
        lifecycle_class: lifecycle.class().to_string(),
        lifecycle_label: lifecycle.label().to_string(),
        lifecycle_title: lifecycle.title().to_string(),
        lead: None,
        lead_avatar: None,
        mine: false,
        starred: false,
        next_deadline: None,
        open_tasks: 0,
        closeout: None,
        billing_open: Vec::new(),
    }
}

/// The matters the reader may reach from this list. An Owner holds every Firm
/// capability, so every matter. An Admin also assigns people to matters
/// nobody is on yet, so every matter in a Firm whose membership they administer, and every
/// matter no Firm owns. Everyone else sees the matters they participate in
/// firm-side.
#[cfg(feature = "server")]
async fn accessible_projects(
    application_store: &store::application_store::ApplicationStore,
    person_id: Option<uuid::Uuid>,
    role: store::persons::Role,
) -> Result<Vec<store::projects::Project>, ServerFnError> {
    if role.is_admin_tier() {
        return store::projects::administrative_projects(role, person_id)
            .await
            .map_err(loader_error);
    }
    store::access::visible_projects_as_lawyer(application_store, person_id, role)
        .await
        .map_err(loader_error)
}

/// One facet per distinct brand key among the viewer's matters, labelled with
/// the brand's resolved display name (the raw key when the registry has none).
#[cfg(feature = "server")]
fn brand_facets_from(
    matters: &[store::projects::Project],
    brands: &[store::brands::Brand],
) -> Vec<BrandFacet> {
    let mut facets: Vec<BrandFacet> = Vec::new();
    for matter in matters {
        if facets.iter().any(|facet| facet.key == matter.brand) {
            continue;
        }
        let name = brands
            .iter()
            .find(|b| b.key == matter.brand)
            .map_or(matter.brand.as_str(), |b| b.name.as_str())
            .to_string();
        facets.push(BrandFacet {
            key: matter.brand.clone(),
            name,
        });
    }
    facets
}

/// The caller's role and person, or a `404` for anyone below the firm tier: the directory is hidden from them, not
/// merely refused.
#[cfg(feature = "server")]
async fn firm_caller() -> Result<(ViewerRole, Option<uuid::Uuid>), ServerFnError> {
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    if !role.is_lawyer_tier() {
        dioxus_fullstack_core::FullstackContext::commit_http_status(
            axum::http::StatusCode::NOT_FOUND,
            None,
        );
        return Err(ServerFnError::new("not found"));
    }
    let PersonId(person_id) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<PersonId>, _>()
            .await
            .map(|axum::Extension(id)| id)
            .unwrap_or_default();
    Ok((
        role,
        person_id.and_then(|raw| raw.parse::<uuid::Uuid>().ok()),
    ))
}

/// The request's CSRF token for the star forms, empty when the route injects none.
#[cfg(feature = "server")]
async fn page_csrf() -> String {
    dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<crate::csrf::CsrfToken>, _>()
        .await
        .map(|axum::Extension(token)| token.0)
        .unwrap_or_default()
}

/// Fetch the projects list for the current request.
#[server]
pub async fn get_project_list() -> Result<ProjectListView, ServerFnError> {
    let (role, person_id) = firm_caller().await?;
    let axum::extract::Query(query) = dioxus_fullstack_core::FullstackContext::extract::<
        axum::extract::Query<ProjectListQuery>,
        _,
    >()
    .await?;
    let sort = query
        .sort
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "next".into());
    let view_key = match query.view.as_deref() {
        Some(v) if MATTER_VIEWS.iter().any(|(k, _)| *k == v) => v.to_string(),
        _ if query.status.is_some() => "custom".into(),
        _ => "mine".into(),
    };
    let term = query.term.unwrap_or_default();
    let statuses = selected_statuses(query.status.as_deref());
    let brand_keys = selected_filter_keys(query.brand.as_deref());
    let label_ids = selected_filter_keys(query.label.as_deref());
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let mut matters = accessible_projects(
        &application_store,
        person_id,
        crate::lawyer_dashboard::store_role(role),
    )
    .await?;
    store::access::filter_workspace_projects(&mut matters, query.firm);
    let counts = crate::workspace_agenda::workspace_counts(&matters).await?;
    let brands = directory_brands(&application_store).await?;
    // A failed lifecycle lookup propagates rather than badging every matter
    // as a pitch.
    let (_, has_closing) = store::projects::matter_lifecycle_sets(&application_store, &matters)
        .await
        .map_err(loader_error)?;

    let has_engagement = store::projects::onboarding_official_sets(&application_store, &matters)
        .await
        .map_err(loader_error)?;

    // Brand facets come from the viewer's matters before the brand filter is
    // applied, so a chip never offers a value that would select nothing here.
    let brand_facets = brand_facets_from(&matters, &brands);
    let (mut project_labels, label_facets) = active_label_facets(&matters).await?;
    let selected_labels: Vec<_> = label_facets
        .iter()
        .filter(|label| label_ids.contains(&label.id))
        .collect();

    let extras = MatterExtras::load(&application_store, &matters, person_id).await?;
    let mut rows: Vec<ProjectRow> = matters
        .into_iter()
        // The brand filter matches the raw registry key, before the row's
        // brand-name resolution.
        .filter(|m| {
            brand_keys.is_empty()
                || brand_keys
                    .iter()
                    .any(|key| m.brand.eq_ignore_ascii_case(key))
        })
        .map(|m| {
            let brand_name = brands
                .iter()
                .find(|b| b.key == m.brand)
                .map_or(m.brand.as_str(), |b| b.name.as_str())
                .to_string();
            let has_eng = has_engagement.contains(&m.id);
            let has_close = has_closing.contains(&m.id);
            let labels = project_labels.remove(&m.id).unwrap_or_default();
            let id = m.id;
            let mut row = project_row(brand_name, m, has_eng, has_close, labels);
            extras.fill(id, &mut row);
            row
        })
        .filter(|row| {
            in_view(row, &view_key, &statuses)
                && matches_term(row, &term)
                && labels_match(&row.labels, &selected_labels)
        })
        .collect();
    sort_rows(&mut rows, &parse_sort(&sort));
    let labels = selected_labels
        .into_iter()
        .map(|label| label.id.clone())
        .collect();

    Ok(ProjectListView {
        firm: query.firm,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        rows,
        sort,
        role,
        statuses,
        brands: brand_keys,
        brand_facets,
        label_facets,
        labels,
        logo: crate::app_chrome::app_logo_from_context().await,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        error: query.error.filter(|message| !message.is_empty()),
        view: view_key,
        term,
        csrf: page_csrf().await,
        today: Some(chrono::Utc::now().date_naive()),
        shell_person: crate::workspace_agenda::shell_person(&application_store, person_id, role)
            .await?,
        counts,
    })
}

/// What the Matters list shows beside each matter, read once for every visible matter: its lead, whether the viewer
/// works on it or starred it, its next open deadline and its open tasks.
#[cfg(feature = "server")]
struct MatterExtras {
    /// Each matter's lead: name and photo href.
    leads: std::collections::HashMap<uuid::Uuid, (String, Option<String>)>,
    mine: std::collections::HashSet<uuid::Uuid>,
    starred: std::collections::HashSet<uuid::Uuid>,
    next: std::collections::HashMap<uuid::Uuid, (String, chrono::NaiveDate)>,
    open_tasks: std::collections::HashMap<uuid::Uuid, usize>,
    closeout: std::collections::HashMap<uuid::Uuid, store::closeout_checks::CloseoutChecks>,
}

#[cfg(feature = "server")]
impl MatterExtras {
    async fn load(
        db: &store::application_store::ApplicationStore,
        matters: &[store::projects::Project],
        person_id: Option<uuid::Uuid>,
    ) -> Result<Self, ServerFnError> {
        use std::collections::{HashMap, HashSet};
        let ids: Vec<uuid::Uuid> = matters.iter().map(|m| m.id).collect();
        let wanted: HashSet<uuid::Uuid> = ids.iter().copied().collect();
        let roles: Vec<_> = store::projects::all_participations(db)
            .await
            .map_err(loader_error)?
            .into_iter()
            .filter(|r| wanted.contains(&r.project_id))
            .collect();
        let mine = roles
            .iter()
            .filter(|r| Some(r.person_id) == person_id)
            .map(|r| r.project_id)
            .collect();
        let dri_ids: Vec<uuid::Uuid> = roles
            .iter()
            .filter(|r| r.is_lawyer_dri)
            .map(|r| r.person_id)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let names: HashMap<uuid::Uuid, (String, Option<String>)> =
            store::persons::find_by_ids(db, &dri_ids)
                .await
                .map_err(loader_error)?
                .into_iter()
                .map(|p| {
                    let avatar = p
                        .profile_image_url
                        .as_ref()
                        .map(|_| format!("/app/people/{}/avatar", p.id));
                    (p.id, (p.name, avatar))
                })
                .collect();
        let mut leads = HashMap::new();
        for r in roles.iter().filter(|r| r.is_lawyer_dri) {
            if let Some(name) = names.get(&r.person_id) {
                leads.entry(r.project_id).or_insert_with(|| name.clone());
            }
        }
        let mut next: HashMap<uuid::Uuid, (String, chrono::NaiveDate)> = HashMap::new();
        for d in store::project_deadlines::list_for_projects(&ids)
            .await
            .map_err(loader_error)?
            .into_iter()
            .filter(|d| d.status == store::project_deadlines::STATUS_OPEN)
        {
            let day = d.due_on.as_ref().map(|on| on.date).or_else(|| {
                chrono::DateTime::parse_from_rfc3339(&d.due_at)
                    .ok()
                    .map(|at| at.date_naive())
            });
            let Some(day) = day else { continue };
            if next.get(&d.project_id).is_none_or(|(_, held)| day < *held) {
                let title = crate::workspace_agenda::deadline_title(
                    d.title.as_deref(),
                    d.description.as_deref(),
                    &d.authority,
                    d.category.as_deref(),
                );
                next.insert(d.project_id, (title, day));
            }
        }
        let pg = store::postgres::PostgresDb::application()
            .await
            .map_err(loader_error)?;
        let mut open_tasks = HashMap::new();
        for t in store::tasks::list_for_projects(&pg, &ids)
            .await
            .map_err(loader_error)?
            .into_iter()
            .filter(|t| t.state != store::tasks::TaskState::Done)
        {
            *open_tasks.entry(t.project_id).or_insert(0) += 1;
        }
        let starred = match person_id {
            Some(id) => store::project_stars::starred(&pg, id)
                .await
                .map_err(loader_error)?,
            None => HashSet::new(),
        };
        let closed: Vec<uuid::Uuid> = matters
            .iter()
            .filter(|m| matches!(m.status.as_str(), "closed" | "archived"))
            .map(|m| m.id)
            .collect();
        let closeout = store::closeout_checks::for_projects(db, &pg, &closed)
            .await
            .map_err(loader_error)?;
        Ok(Self {
            leads,
            mine,
            starred,
            next,
            open_tasks,
            closeout,
        })
    }

    fn fill(&self, id: uuid::Uuid, row: &mut ProjectRow) {
        if let Some((name, avatar)) = self.leads.get(&id) {
            row.lead = Some(name.clone());
            row.lead_avatar.clone_from(avatar);
        }
        row.mine = self.mine.contains(&id);
        row.starred = self.starred.contains(&id);
        row.next_deadline = self.next.get(&id).cloned();
        row.open_tasks = self.open_tasks.get(&id).copied().unwrap_or(0);
        if let Some(checks) = self.closeout.get(&id) {
            row.closeout = Some((checks.billing_complete, checks.testimonial_complete));
            row.billing_open.clone_from(&checks.billing_open);
        }
    }
}

#[cfg(feature = "server")]
async fn directory_brands(
    db: &store::application_store::ApplicationStore,
) -> Result<Vec<store::brands::Brand>, ServerFnError> {
    let mut brands = store::brands::system_wide(db).await.map_err(loader_error)?;
    brands.extend(
        store::brands::all_firm_scoped(db)
            .await
            .map_err(loader_error)?,
    );
    Ok(brands)
}

#[cfg(feature = "server")]
async fn active_label_facets(
    matters: &[store::projects::Project],
) -> Result<
    (
        std::collections::HashMap<uuid::Uuid, Vec<LabelFacet>>,
        Vec<LabelFacet>,
    ),
    ServerFnError,
> {
    let project_ids: Vec<_> = matters.iter().map(|matter| matter.id).collect();
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(loader_error)?;
    let labels = store::project_labels::active_for_projects(&pg, &project_ids)
        .await
        .map_err(loader_error)?;
    let project_labels: std::collections::HashMap<_, Vec<_>> = labels
        .into_iter()
        .map(|(id, labels)| (id, labels.iter().map(label_facet).collect()))
        .collect();
    let facets = project_labels
        .values()
        .flatten()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok((project_labels, facets))
}

#[cfg(feature = "server")]
fn label_facet(label: &store::project_labels::Label) -> LabelFacet {
    LabelFacet {
        id: label.id.to_string(),
        name: label.name.clone(),
        category: label.category.clone(),
    }
}

#[cfg(any(feature = "server", test))]
fn labels_match(labels: &[LabelFacet], selected: &[&LabelFacet]) -> bool {
    selected.iter().all(|selection| {
        selected.iter().any(|candidate| {
            candidate.category == selection.category
                && labels.iter().any(|label| label.id == candidate.id)
        })
    })
}

/// One toggle chip in a labelled filter row.
struct FilterChip {
    label: String,
    selected: bool,
    href: String,
}

fn view_href(view: &ProjectListView, sort: &str, filters: &[(String, String)]) -> String {
    let mut pairs = filters.to_vec();
    if let Some(id) = view.firm {
        pairs.push(("firm".into(), id.to_string()));
    }
    list_href(sort, &pairs)
}

fn label_groups(view: &ProjectListView) -> Vec<(&str, Vec<FilterChip>)> {
    view.label_facets
        .chunk_by(|left, right| left.category == right.category)
        .map(|group| {
            let chips = group
                .iter()
                .map(|label| FilterChip {
                    label: label.name.clone(),
                    selected: view.labels.contains(&label.id),
                    href: view_href(
                        view,
                        &view.sort,
                        &filters_query(
                            &view.statuses,
                            &view.brands,
                            &toggle_key(&view.labels, &label.id),
                        ),
                    ),
                })
                .collect();
            (group[0].category.as_str(), chips)
        })
        .collect()
}

/// The Matters page in the prototype's layout (`mattersView` in `guieb-shook/navigator/v1/app.js`): the saved views,
/// search, brand and sort, label chips, and one row per matter with its lead, next deadline and open tasks. The star
/// is the viewer's own bookmark. Navigator's status, brand and label filters and its sorts carry over; the board view
/// and the stage column wait on stage lists per matter type.
#[component]
pub fn LawyerProjects() -> Element {
    let resource = use_server_future(get_project_list)?;
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "projects", p { "Failed to load projects." } }
            }
        }
        None => {
            return rsx! {
                main { id: "projects", p { "Loading…" } }
            }
        }
    };
    rsx! {
        document::Title { "Matters · Navigator" }
        crate::redesign::Shell {
            destinations: view.counts.destinations(view.role, view.firm, false),
            active: "Projects",
            logo: view.logo.clone(),
            person: view.shell_person.clone(),
            firms: crate::redesign::ShellFirms { firms: Vec::new(), selected: view.firm, path: "/app/projects".into() },
            alerts: view.counts.overdue(),
            {matters_body(&view)}
        }
    }
}

/// The page's address with one query value changed and every other kept.
fn matters_href(view: &ProjectListView, key: &str, value: &str) -> String {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let view_key = if key == "view" {
        value
    } else {
        view.view.as_str()
    };
    if view_key == "custom" {
        pairs.extend(status_query(&view.statuses));
    } else if view_key != "mine" {
        pairs.push(("view".into(), view_key.into()));
    }
    let term = if key == "term" {
        value
    } else {
        view.term.as_str()
    };
    if !term.is_empty() {
        pairs.push(("term".into(), term.into()));
    }
    pairs.extend(brand_query(&view.brands));
    if !view.labels.is_empty() {
        pairs.push(("label".into(), view.labels.join(",")));
    }
    if let Some(id) = view.firm {
        pairs.push(("firm".into(), id.to_string()));
    }
    let sort = if key == "sort" {
        value
    } else {
        view.sort.as_str()
    };
    let href = list_href(if sort == "next" { "" } else { sort }, &pairs);
    // The default sort has no value, so it leaves no empty `sort=` behind.
    href.strip_suffix("&sort=")
        .or_else(|| href.strip_suffix("?sort="))
        .map_or_else(|| href.clone(), str::to_string)
}

/// The sorts the select offers: the prototype's two, then Navigator's columns.
const SORTS: [(&str, &str); 7] = [
    ("next", "Sort: next deadline"),
    ("name", "Sort: name"),
    ("code", "Sort: code"),
    ("brand", "Sort: brand"),
    ("status", "Sort: status"),
    ("lead", "Sort: lead"),
    ("tasks", "Sort: open tasks"),
];

/// The table's sortable columns: `(sort key, header, class)`.
const SORT_COLUMNS: [(&str, &str, &str); 5] = [
    ("name", "Matter", ""),
    ("brand", "Practice area", "hide-sm"),
    ("lead", "Lead", ""),
    ("next", "Next deadline", ""),
    ("tasks", "Open tasks", "hide-xs r"),
];

/// One sortable header: a link that sorts by `key`, flipping the direction when it already does.
fn sort_header(view: &ProjectListView, key: &str, label: &str, class: &str) -> Element {
    use crate::components::data_table::SortState;
    let state = SortState::parse(Some(&view.sort));
    let href = matters_href(view, "sort", &state.toggling(key).encoded());
    let direction = state.direction_for(key);
    let aria_sort = match direction {
        Some(crate::components::data_table::Direction::Ascending) => "ascending",
        Some(crate::components::data_table::Direction::Descending) => "descending",
        None => "none",
    };
    rsx! {
        th { class: "sortable {class}", "aria-sort": "{aria_sort}",
            a { href: "{href}", style: "color:inherit;text-decoration:none",
                "{label}"
                if let Some(d) = direction { " {d.arrow()}" }
            }
        }
    }
}

fn matters_body(view: &ProjectListView) -> Element {
    let active = view
        .rows
        .iter()
        .filter(|r| r.lifecycle_label == "active")
        .count();
    let pitches = view
        .rows
        .iter()
        .filter(|r| r.lifecycle_label == "pitch")
        .count();
    let label_groups = label_groups(view);
    let today = view.today.unwrap_or_default();
    let here = matters_href(view, "", "");
    rsx! {
        div { class: "page-head",
            div {
                h1 { "Matters" }
                p { "{active} active · {pitches} pitches shown" }
            }
            div { class: "actions",
                a { class: "btn primary", href: "/app/projects/new", {crate::redesign::ic("plus")} "New matter" }
            }
        }
        form { class: "filters", method: "get", action: "/app/projects", id: "matter-filters",
            if view.view == "custom" {
                for (k, v) in status_query(&view.statuses) { input { r#type: "hidden", name: "{k}", value: "{v}" } }
            } else if view.view != "mine" {
                input { r#type: "hidden", name: "view", value: "{view.view}" }
            }
            if !view.brands.is_empty() { input { r#type: "hidden", name: "brand", value: "{view.brands.join(\",\")}" } }
            if !view.labels.is_empty() { input { r#type: "hidden", name: "label", value: "{view.labels.join(\",\")}" } }
            if let Some(id) = view.firm { input { r#type: "hidden", name: "firm", value: "{id}" } }
            div { class: "seg",
                for (k, label) in MATTER_VIEWS {
                    a { class: if view.view == k { "on" } else { "" }, href: "{matters_href(view, \"view\", k)}", "{label}" }
                }
            }
            span { class: "grow" }
            input { class: "field search-in", name: "term", placeholder: "Search matters", "aria-label": "Search matters", value: "{view.term}" }
            if view.brand_facets.len() > 1 {
                select { class: "field", name: "brand", "data-matter-switch": "true", "aria-label": "Brand",
                    option { value: "", "All brands" }
                    for b in &view.brand_facets {
                        option { value: "{b.key}", selected: view.brands.len() == 1 && view.brands[0].eq_ignore_ascii_case(&b.key), "{b.name}" }
                    }
                }
            }
            select { class: "field hide-sm", name: "sort", "data-matter-switch": "true", "aria-label": "Sort",
                for (k, label) in SORTS { option { value: "{k}", selected: view.sort == k, "{label}" } }
            }
            noscript { button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Apply" } }
        }
        for (category, chips) in label_groups.iter() {
            div { class: "filters", role: "group", "aria-label": "{category}", style: "margin-top:-6px",
                span { class: "small muted", "{category}" }
                for chip in chips.iter() {
                    a { class: if chip.selected { "chip on" } else { "chip" }, href: "{chip.href}",
                        "aria-label": if chip.selected { format!("{}, remove filter", chip.label) } else { format!("{}, apply filter", chip.label) },
                        "{chip.label}"
                    }
                }
            }
        }
        if let Some(error) = view.error.as_ref() {
            div { class: "callout warn", role: "alert", style: "margin-bottom:12px", "{error}" }
        }
        div { class: "card table-wrap",
            table { class: "table",
                thead { tr {
                    th { style: "width:34px" }
                    for (key, label, class) in SORT_COLUMNS { {sort_header(view, key, label, class)} }
                } }
                tbody {
                    for row in view.rows.iter() { {matter_row(row, today, &view.csrf, &here)} }
                    if view.rows.is_empty() {
                        tr { td { colspan: "6", class: "empty",
                            "No matters match. "
                            if view.view == "mine" && view.term.is_empty() {
                                a { href: "{matters_href(view, \"view\", \"active\")}", "See all active matters" }
                            } else {
                                a { href: "/app/projects/new", "Add a matter." }
                            }
                        } }
                    }
                }
            }
        }
    }
}

/// One matter row: star, name with code and status, practice area, lead, next deadline and open tasks. The row opens
/// the matter.
fn matter_row(row: &ProjectRow, today: chrono::NaiveDate, csrf: &str, here: &str) -> Element {
    let area = row
        .labels
        .iter()
        .map(|l| l.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    rsx! {
        tr { "data-href": "/app/projects/{row.code}",
            td {
                form { method: "post", action: "/app/projects/{row.code}/star", style: "display:contents", "data-star": "true",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    input { r#type: "hidden", name: "on", value: if row.starred { "0" } else { "1" } }
                    input { r#type: "hidden", name: "return_to", value: "{here}" }
                    button { class: if row.starred { "star on" } else { "star" }, r#type: "submit",
                        "aria-label": if row.starred { format!("Unstar {}", row.name) } else { format!("Star {}", row.name) },
                        "aria-pressed": if row.starred { "true" } else { "false" },
                        {crate::redesign::ic("star")}
                    }
                }
            }
            td { class: "m-name",
                a { href: "/app/projects/{row.code}", "data-action": "view", "aria-label": "{row.code}, view details for {row.name}",
                    b { "{row.name}" }
                }
                span { class: "code", "{row.code}" }
                " "
                match row.lifecycle_label.as_str() {
                    "pitch" => rsx! { span { class: "tag amber", title: "{row.lifecycle_title}", "Pitch" } },
                    "closed" => rsx! {
                        span { class: "tag grey", title: "{row.lifecycle_title}", "Closed" }
                        if let Some((billing, testimonial)) = row.closeout {
                            {closeout_check("Billing", billing, &row.billing_open)}
                            {closeout_check("Testimonial", testimonial, &[])}
                        }
                    },
                    "open" => rsx! { span { class: "tag grey", title: "{row.lifecycle_title}", "Open" } },
                    _ => rsx! {},
                }
            }
            td { class: "hide-sm",
                if area.is_empty() {
                    "{row.brand_name}"
                } else {
                    "{area}"
                    div { class: "small muted", "{row.brand_name}" }
                }
            }
            td {
                if let (Some(lead), Some(src)) = (&row.lead, &row.lead_avatar) {
                    span { class: "avatars",
                        img { class: "avatar sm", src: "{src}", alt: "{lead}", title: "{lead}", width: "22", height: "22", style: "object-fit:cover" }
                    }
                } else if let Some(lead) = &row.lead {
                    span { class: "avatars", span { class: "avatar sm", title: "{lead}", "{crate::redesign::initials(lead)}" } }
                } else {
                    span { class: "small muted", "—" }
                }
            }
            td { class: "small",
                if let Some((title, date)) = &row.next_deadline {
                    div { style: "max-width:240px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis", title: "{title}", "{title}" }
                    {crate::workspace_agenda::due_tag_for(today, *date)}
                    " " span { class: "muted", {date.format("%b %-d").to_string()} }
                } else {
                    span { class: "muted", "—" }
                }
            }
            td { class: "hide-xs r",
                if row.open_tasks > 0 { "{row.open_tasks}" } else { span { class: "muted", "0" } }
            }
        }
    }
}

/// One Closeout Check beside a closed matter's status: a check when done, a hollow mark when not. The words carry
/// the state, so it never rests on the mark alone.
fn closeout_check(what: &str, done: bool, open: &[String]) -> Element {
    let state = if done { "complete" } else { "not complete" };
    let title = if open.is_empty() {
        format!("{what} {state}")
    } else {
        format!("{what} {state}: {}", open.join("; "))
    };
    rsx! {
        " "
        span { class: if done { "tag green" } else { "tag amber" }, title: "{title}", "aria-label": "{what} {state}",
            if done {
                crate::components::icon::Icon { name: crate::components::icon::IconName::CheckCircleFill }
            } else {
                crate::components::icon::Icon { name: crate::components::icon::IconName::Circle }
            }
            " {what}"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(statuses: &[&str]) -> Vec<String> {
        statuses.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn label_filters_match_any_value_within_a_category_and_every_category() {
        let divorce = LabelFacet {
            category: "Project type".into(),
            name: "Divorce".into(),
            id: "a".into(),
        };
        let annulment = LabelFacet {
            category: "Project type".into(),
            name: "Annulment".into(),
            id: "b".into(),
        };
        let filed = LabelFacet {
            category: "Court filing".into(),
            name: "Filed".into(),
            id: "c".into(),
        };
        let selected = [&divorce, &annulment, &filed];
        assert!(labels_match(&[divorce.clone(), filed.clone()], &selected));
        assert!(labels_match(&[annulment.clone(), filed.clone()], &selected));
        assert!(!labels_match(
            &[divorce.clone(), annulment.clone()],
            &selected
        ));
        assert!(!labels_match(std::slice::from_ref(&filed), &selected));
        assert!(labels_match(&[], &[]));
    }

    #[test]
    fn no_status_query_selects_all_open_projects() {
        assert_eq!(selected_statuses(None), owned(&["open", "pitch", "active"]));
    }

    #[test]
    fn status_query_is_case_insensitive_canonically_ordered_and_ignores_unknowns() {
        assert_eq!(
            selected_statuses(Some("Closed, pitch,bogus")),
            owned(&["pitch", "closed"])
        );
        assert!(selected_statuses(Some(NO_STATUS)).is_empty());
    }

    #[test]
    fn brand_filter_is_case_insensitive_deduplicated_and_absent_means_all() {
        assert!(selected_filter_keys(None).is_empty());
        assert!(selected_filter_keys(Some("")).is_empty());
        assert_eq!(
            selected_filter_keys(Some(" Neon , neon,delete-your-data")),
            owned(&["neon", "delete-your-data"])
        );
    }

    #[test]
    fn brand_toggling_round_trips_through_the_query() {
        let with_neon = toggle_key(&[], "neon");
        assert_eq!(with_neon, owned(&["neon"]));
        let with_both = toggle_key(&with_neon, "Vesta");
        assert_eq!(
            brand_query(&with_both),
            vec![("brand".to_string(), "neon,vesta".to_string())]
        );
        assert_eq!(toggle_key(&with_both, "vesta"), with_neon);
        assert!(brand_query(&toggle_key(&with_neon, "neon")).is_empty());
    }

    #[test]
    fn filter_queries_carry_both_filters_and_compose_with_the_sort() {
        let statuses = owned(&["pitch", "closed"]);
        let brands = owned(&["neon"]);
        assert_eq!(
            list_href("name", &filters_query(&statuses, &brands, &[])),
            "/app/projects?brand=neon&status=pitch,closed&sort=name"
        );
        assert_eq!(list_href("name", &[]), "/app/projects?sort=name");
        assert_eq!(list_href("", &[]), "/app/projects");
    }

    fn row(status: &str, mine: bool, starred: bool) -> ProjectRow {
        ProjectRow {
            code: "acme-v-roe".into(),
            name: "Acme v. Roe".into(),
            brand_name: "Neon".into(),
            labels: vec![LabelFacet {
                category: "Project type".into(),
                name: "Divorce".into(),
                id: "a".into(),
            }],
            lifecycle_class: String::new(),
            lifecycle_label: status.into(),
            lifecycle_title: String::new(),
            lead: None,
            lead_avatar: None,
            mine,
            starred,
            next_deadline: None,
            open_tasks: 0,
            closeout: None,
            billing_open: Vec::new(),
        }
    }

    #[test]
    fn a_closed_matter_shows_its_billing_and_testimonial_checks() {
        fn app() -> Element {
            let mut settled = row("closed", false, false);
            settled.closeout = Some((true, false));
            let mut owing = row("closed", false, false);
            owing.code = "owing".into();
            owing.closeout = Some((false, true));
            owing.billing_open = vec!["1 Legal Plan Claim(s) not yet decided".into()];
            let open = row("active", false, false);
            let view = ProjectListView {
                view: "closed".into(),
                rows: vec![settled, owing, open],
                ..Default::default()
            };
            matters_body(&view)
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains(r#"aria-label="Billing complete""#), "{html}");
        assert!(
            html.contains(r#"aria-label="Testimonial not complete""#),
            "{html}"
        );
        assert!(
            html.contains("Billing not complete: 1 Legal Plan Claim(s) not yet decided"),
            "{html}"
        );
        assert!(
            html.contains(r#"aria-label="Testimonial complete""#),
            "{html}"
        );
        assert_eq!(html.matches("aria-label=\"Billing ").count(), 2, "{html}");
    }

    #[cfg(feature = "server")]
    #[test]
    fn each_saved_view_selects_its_matters() {
        let custom = owned(&["pitch"]);
        assert!(in_view(&row("active", true, false), "mine", &custom));
        assert!(!in_view(&row("closed", true, false), "mine", &custom));
        assert!(!in_view(&row("active", false, false), "mine", &custom));
        assert!(in_view(&row("open", false, false), "active", &custom));
        assert!(!in_view(&row("pitch", false, false), "active", &custom));
        assert!(in_view(&row("closed", false, true), "starred", &custom));
        assert!(in_view(&row("pitch", false, false), "custom", &custom));
        assert!(!in_view(&row("active", false, false), "custom", &custom));
    }

    #[cfg(feature = "server")]
    #[test]
    fn search_reads_code_name_brand_and_labels() {
        let r = row("active", true, false);
        for term in ["acme", "ROE", "neon", "divorce", ""] {
            assert!(matches_term(&r, term), "{term}");
        }
        assert!(!matches_term(&r, "probate"));
    }

    #[cfg(feature = "server")]
    #[test]
    fn lead_and_open_task_sorts_order_rows_and_leadless_matters_go_last() {
        let mut rows = vec![
            row("active", true, false),
            row("active", true, false),
            row("active", true, false),
        ];
        rows[0].code = "none".into();
        rows[1].code = "zed".into();
        rows[1].lead = Some("Zed Lawyer".into());
        rows[1].open_tasks = 1;
        rows[2].code = "amy".into();
        rows[2].lead = Some("Amy Lawyer".into());
        rows[2].open_tasks = 5;
        sort_rows(&mut rows, &parse_sort("lead"));
        let codes = |rows: &[ProjectRow]| rows.iter().map(|r| r.code.clone()).collect::<Vec<_>>();
        assert_eq!(codes(&rows), ["amy", "zed", "none"]);
        sort_rows(&mut rows, &parse_sort("-tasks"));
        assert_eq!(codes(&rows), ["amy", "zed", "none"]);
        sort_rows(&mut rows, &parse_sort("tasks"));
        assert_eq!(codes(&rows), ["none", "zed", "amy"]);
    }

    #[test]
    fn headers_link_to_their_sort_and_the_lead_shows_their_photo() {
        fn app() -> Element {
            let mut photo = row("active", true, false);
            photo.lead = Some("Photo Holder".into());
            photo.lead_avatar = Some("/app/people/abc/avatar".into());
            let mut plain = row("active", true, false);
            plain.code = "other".into();
            plain.lead = Some("Plain Lead".into());
            let view = ProjectListView {
                view: "mine".into(),
                sort: "name".into(),
                rows: vec![photo, plain],
                ..Default::default()
            };
            matters_body(&view)
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        // The active column flips; the others sort ascending by their own key.
        assert!(
            html.contains(r#"href="/app/projects?sort=-name""#),
            "{html}"
        );
        assert!(html.contains(r#"aria-sort="ascending""#), "{html}");
        assert!(html.contains(r#"href="/app/projects?sort=lead""#), "{html}");
        assert!(
            html.contains(r#"href="/app/projects?sort=tasks""#),
            "{html}"
        );
        // The default sort leaves no `sort=` behind.
        assert!(html.contains(r#"href="/app/projects""#), "{html}");
        assert!(html.contains(r#"src="/app/people/abc/avatar""#), "{html}");
        assert!(html.contains(">PL<") && !html.contains(">PH<"), "{html}");
    }

    #[test]
    fn view_links_keep_the_search_and_drop_the_default_sort() {
        let view = ProjectListView {
            view: "mine".into(),
            sort: "next".into(),
            term: "acme".into(),
            ..Default::default()
        };
        assert_eq!(
            matters_href(&view, "view", "starred"),
            "/app/projects?term=acme&view=starred"
        );
        assert_eq!(
            matters_href(&view, "sort", "name"),
            "/app/projects?term=acme&sort=name"
        );
    }
}
