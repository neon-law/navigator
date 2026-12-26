//! `/app/projects/{code}/{slug}` — one declared [Matter
//! Page](../../../docs/glossary/matter-page.md), through the reader's own
//! [Lens](../../../docs/glossary/lens.md).
//!
//! The lens is a fact about the person, never about the URL: the loader
//! re-checks participation exactly as the matter show page does
//! (`store::access::matter_viewer`) and derives the lens from it. A
//! non-participant, an unknown slug, and a page that declares no face for
//! this reader are the same committed `404`, so the response never confirms
//! that a matter or a page exists.
//!
//! The pages come from the Project's synced `matter_page` rows, never from
//! git. The tab strip ([`CaseNav`]) starts with Overview and the core tabs the
//! reader may open, then lists each declared page with a face for this reader
//! in declared order. One strip serves the show page, its built-in sections,
//! and every declared page.

#[cfg(feature = "server")]
use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use super::{PageLens, SectionBody, SectionView};
use crate::people::ViewerRole;

/// One tab of the matter's page strip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageTab {
    pub label: String,
    pub href: String,
}

/// Everything one rendered page needs, display-ready. An empty `title`
/// means not found.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct MatterPageView {
    pub code: String,
    pub matter_name: String,
    pub slug: String,
    pub title: String,
    pub lens: PageLens,
    pub sections: Vec<SectionView>,
    pub tabs: Vec<PageTab>,
    /// Verified onboarding replaces the pitch with a link to the engagement's records.
    #[serde(default)]
    pub engagement_handoff: Option<PageTab>,
    pub role: ViewerRole,
    pub logo: Option<crate::components::AppLogo>,
    pub tokens_href: String,
    /// Set when a firm-side reader previews this page through a client lens.
    #[serde(default)]
    pub preview: Option<crate::client_preview::ClientPreview>,
    /// The signed-in person, for the redesign's sidebar on the firm's view.
    #[serde(default)]
    pub shell_person: Option<crate::redesign::ShellPerson>,
    /// The extra tabs this matter pins after the fixed nine, oldest first.
    #[serde(default)]
    pub pinned_tabs: Vec<String>,
}

impl std::fmt::Debug for MatterPageView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MatterPageView")
            .field("found", &!self.title.is_empty())
            .field("lens", &self.lens)
            .field("section_count", &self.sections.len())
            .field("role", &self.role)
            .field("preview", &self.preview)
            .finish_non_exhaustive()
    }
}

impl MatterPageView {
    fn not_found(role: ViewerRole) -> Self {
        Self {
            code: String::new(),
            matter_name: String::new(),
            slug: String::new(),
            title: String::new(),
            lens: PageLens::Client,
            sections: Vec::new(),
            tabs: Vec::new(),
            engagement_handoff: None,
            role,
            logo: None,
            tokens_href: String::new(),
            preview: None,
            shell_person: None,
            pinned_tabs: Vec::new(),
        }
    }
}

/// One link per page with a face for `lens`, in declared order. The single
/// answer to "which pages can this reader open", shared by the tab strip and
/// the Project portal banner so neither can link a page the route would 404.
#[cfg(feature = "server")]
#[must_use]
pub fn page_links(code: &str, pages: &[rules::pages::PageEntry], lens: PageLens) -> Vec<PageTab> {
    pages
        .iter()
        .filter(|page| page.lenses.contains_key(lens.as_str()))
        // A page synced before its slug became a built-in section's path is
        // shadowed by that route; linking it would open the wrong section.
        // The next sync's `Y021` names it to the author.
        .filter(|page| {
            !MatterTab::ROUTED
                .iter()
                .any(|tab| tab.segment() == page.slug)
        })
        .map(|page| PageTab {
            label: page.title.clone(),
            href: format!("/app/projects/{code}/{}", page.slug),
        })
        .collect()
}

/// The page strip for a matter: the show page first, then each page with a
/// face for `lens`. A pure function of the stored entries, so the strip and
/// the route can never disagree about which pages a reader has.
#[cfg(feature = "server")]
#[must_use]
pub fn page_tabs(code: &str, pages: &[rules::pages::PageEntry], lens: PageLens) -> Vec<PageTab> {
    let mut tabs = vec![MatterTab::Overview.page_tab(code)];
    tabs.extend(page_links(code, pages, lens));
    tabs
}

/// The lens a matter viewer reads pages through.
#[cfg(feature = "server")]
#[must_use]
pub fn lens_for_viewer(viewer: store::access::MatterViewer) -> PageLens {
    use store::access::MatterViewer;
    match viewer {
        MatterViewer::Client | MatterViewer::ClientDri => PageLens::Client,
        MatterViewer::Clerk => PageLens::Clerk,
        MatterViewer::Lawyer | MatterViewer::LawyerDri => PageLens::Lawyer,
    }
}

/// A built-in section of the matter show page. Each one is a real path —
/// `/app/projects/{code}/{segment}` — never a query parameter, so the strip,
/// the route table, and a bookmarked link all name the same thing. Overview is
/// the show page itself and has no segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatterTab {
    #[default]
    Overview,
    Onboarding,
    Deadlines,
    Tasks,
    Communications,
    Documents,
    Billing,
    Participants,
    /// Everyone tied to the matter who is not on the firm: the client, the other side, the court, and others.
    Contacts,
    Testimonial,
    Timeline,
    Docket,
    Notes,
    Calendar,
    Fields,
    TimeExpenses,
    Transactions,
}

impl MatterTab {
    /// Every built-in with its own path, which the show-page mount routes.
    pub const ROUTED: [Self; 16] = [
        Self::Onboarding,
        Self::Deadlines,
        Self::Billing,
        Self::Tasks,
        Self::Communications,
        Self::Documents,
        Self::Participants,
        Self::Contacts,
        Self::Testimonial,
        Self::Timeline,
        Self::Docket,
        Self::Notes,
        Self::Calendar,
        Self::Fields,
        Self::TimeExpenses,
        Self::Transactions,
    ];

    /// The built-in sections available on the firm workbench.
    pub const WORKBENCH: [Self; 15] = [
        Self::Onboarding,
        Self::Deadlines,
        Self::Billing,
        Self::Tasks,
        Self::Communications,
        Self::Documents,
        Self::Participants,
        Self::Contacts,
        Self::Timeline,
        Self::Docket,
        Self::Notes,
        Self::Calendar,
        Self::Fields,
        Self::TimeExpenses,
        Self::Transactions,
    ];

    #[must_use]
    pub const fn is_financial(self) -> bool {
        matches!(
            self,
            Self::Billing | Self::TimeExpenses | Self::Transactions
        )
    }

    /// The path segment under `/app/projects/{code}`; empty for Overview.
    #[must_use]
    pub const fn segment(self) -> &'static str {
        match self {
            Self::Overview => "",
            Self::Onboarding => "onboarding",
            Self::Deadlines => "deadlines",
            Self::Tasks => "tasks",
            Self::Communications => "communications",
            Self::Documents => "documents",
            Self::Billing => "billing",
            Self::Participants => "participants",
            Self::Contacts => "contacts",
            Self::Testimonial => "testimonial",
            Self::Timeline => "matter-timeline",
            Self::Docket => "court-docket",
            Self::Notes => "matter-notes",
            Self::Calendar => "matter-calendar",
            Self::Fields => "answers",
            Self::TimeExpenses => "time-expenses",
            Self::Transactions => "invoice-transactions",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            // `rules::pages::SHOW_PAGE_TITLE`, which `Y021` keeps a declared
            // page from repeating; `rules` is server-only, so a test pins it.
            Self::Overview => "Overview",
            Self::Onboarding => "Onboarding",
            Self::Deadlines => "Deadlines",
            Self::Tasks => "Tasks",
            Self::Communications => "Communications",
            Self::Documents => "Documents",
            Self::Billing => "Billing",
            Self::Participants => "Participants",
            Self::Contacts => "Contacts",
            Self::Testimonial => "Testimonial",
            Self::Timeline => "Matter timeline",
            Self::Docket => "Court docket",
            Self::Notes => "Matter notes",
            Self::Calendar => "Matter calendar",
            Self::Fields => "Answers",
            Self::TimeExpenses => "Time & expenses",
            Self::Transactions => "Invoices & transactions",
        }
    }

    /// This tab's address on matter `code`.
    #[must_use]
    pub fn href(self, code: &str) -> String {
        match self {
            Self::Overview => format!("/app/projects/{code}"),
            Self::Onboarding => format!("/app/projects/{code}/onboarding"),
            Self::Deadlines => format!("/app/projects/{code}/deadlines"),
            tab => format!("/app/projects/{code}/{}", tab.segment()),
        }
    }

    #[must_use]
    pub fn page_tab(self, code: &str) -> PageTab {
        PageTab {
            label: self.label().to_string(),
            href: self.href(code),
        }
    }

    /// The tab a show-page request path addresses: `/app/projects/{code}` is
    /// Overview and `/app/projects/{code}/{segment}` its built-in. `None` for
    /// any other path, which the caller answers with a `404`.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        let mut segments = path.split('/').filter(|segment| !segment.is_empty());
        if !matches!(segments.next(), Some("app" | "portal")) || segments.next() != Some("projects")
        {
            return None;
        }
        segments.next()?;
        let tab = match segments.next() {
            None => Self::Overview,
            // Addresses from before tabs were named for what they show (2026-12-07); the routes redirect them.
            Some("finances") => Self::Billing,
            Some("matter-fields") => Self::Fields,
            Some(segment) => Self::ROUTED
                .into_iter()
                .find(|tab| tab.segment() == segment)?,
        };
        segments.next().is_none().then_some(tab)
    }
}

/// The section the current request's path addresses, for a server fn on the
/// show-page mount. `None` when the path names no section.
#[cfg(feature = "server")]
pub async fn request_tab() -> Option<MatterTab> {
    dioxus_fullstack_core::FullstackContext::extract::<axum::http::Uri, _>()
        .await
        .ok()
        .and_then(|uri| {
            if uri.path() == crate::client_preview::PORTAL_PATH {
                Some(MatterTab::Overview)
            } else {
                MatterTab::from_path(uri.path())
            }
        })
}

/// The core sections available after Overview for each Project viewer.
#[cfg(feature = "server")]
#[must_use]
pub fn builtin_tabs(code: &str, viewer: store::access::MatterViewer) -> Vec<PageTab> {
    use store::access::MatterViewer;
    match viewer {
        MatterViewer::Lawyer | MatterViewer::LawyerDri => MatterTab::WORKBENCH
            .iter()
            .map(|tab| tab.page_tab(code))
            .collect(),
        MatterViewer::Clerk => vec![
            PageTab {
                label: "Court date proposals".into(),
                href: clerk_court_dates_href(code),
            },
            project_communications_tab(code),
        ],
        MatterViewer::ClientDri => vec![
            MatterTab::Timeline.page_tab(code),
            MatterTab::Documents.page_tab(code),
            MatterTab::Billing.page_tab(code),
            MatterTab::Fields.page_tab(code),
            MatterTab::Testimonial.page_tab(code),
        ],
        MatterViewer::Client => vec![
            MatterTab::Timeline.page_tab(code),
            MatterTab::Documents.page_tab(code),
            MatterTab::Billing.page_tab(code),
            MatterTab::Fields.page_tab(code),
        ],
    }
}

pub(crate) fn clerk_court_dates_href(code: &str) -> String {
    format!("/app/projects/{code}?review=court-dates")
}

#[cfg(feature = "server")]
fn project_communications_tab(code: &str) -> PageTab {
    PageTab {
        label: MatterTab::Communications.label().to_string(),
        href: format!("/app/projects/{code}/inbox"),
    }
}

/// Project navigation starts with Overview and docket and work links. Declared
/// pages retain their order before the remaining built-ins.
#[cfg(feature = "server")]
#[must_use]
pub fn matter_tabs(
    code: &str,
    pages: &[rules::pages::PageEntry],
    viewer: store::access::MatterViewer,
) -> Vec<PageTab> {
    let mut tabs = vec![MatterTab::Overview.page_tab(code)];
    let court_date_review = clerk_court_dates_href(code);
    let (priority, remaining): (Vec<_>, Vec<_>) =
        builtin_tabs(code, viewer).into_iter().partition(|tab| {
            matches!(
                MatterTab::from_path(&tab.href),
                Some(MatterTab::Deadlines | MatterTab::Tasks)
            ) || tab.href == court_date_review
        });
    tabs.extend(priority);
    tabs.extend(page_links(code, pages, lens_for_viewer(viewer)));
    tabs.extend(remaining);
    if lens_for_viewer(viewer) == PageLens::Client {
        for tab in &mut tabs {
            tab.href = tab.href.replacen("/app/", "/portal/", 1);
        }
    }
    tabs
}

/// [`matter_tabs`] over the Project's stored pages. A read failure drops the
/// declared pages rather than the show page.
#[cfg(feature = "server")]
pub async fn stored_page_tabs(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    code: &str,
    viewer: store::access::MatterViewer,
) -> Vec<PageTab> {
    let entries: Vec<rules::pages::PageEntry> =
        store::matter_pages::list_for_project(application_store, project_id)
            .await
            .map(|stored| stored.into_iter().map(|page| page.entry).collect())
            .unwrap_or_default();
    let mut tabs = matter_tabs(code, &entries, viewer);
    if viewer != store::access::MatterViewer::Clerk
        && store::projects::find_by_id(application_store, project_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|project| store::matter_workspace::offered_for_brand(&project.brand))
    {
        tabs.push(PageTab {
            label: "Workspace".into(),
            href: if lens_for_viewer(viewer) == PageLens::Client {
                store::matter_workspace::path(code).replacen("/app/", "/portal/", 1)
            } else {
                store::matter_workspace::path(code)
            },
        });
    }
    tabs
}

/// The matter's pinned tabs, oldest first. A read failure shows the fixed strip alone.
#[cfg(feature = "server")]
pub async fn stored_pins(project_id: uuid::Uuid) -> Vec<String> {
    match store::postgres::PostgresDb::application().await {
        Ok(pg) => store::pinned_tabs::list(&pg, project_id)
            .await
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// The pins a lens sees: the firm's, or none for a client or clerk.
#[cfg(feature = "server")]
async fn lawyer_pins(lens: PageLens, project_id: uuid::Uuid) -> Vec<String> {
    if lens == PageLens::Lawyer {
        stored_pins(project_id).await
    } else {
        Vec::new()
    }
}

/// The sections `slug` shows on `lens`, in declared order, or `None` when the
/// slug names no stored page or the page declares no face for this lens.
#[cfg(feature = "server")]
#[must_use]
pub fn page_sections(
    pages: &[rules::pages::PageEntry],
    slug: &str,
    lens: PageLens,
) -> Option<(rules::pages::PageEntry, Vec<rules::dashboard::Section>)> {
    let rules_lens = match lens {
        PageLens::Client => rules::dashboard::Lens::Client,
        PageLens::Lawyer => rules::dashboard::Lens::Lawyer,
        PageLens::Clerk => rules::dashboard::Lens::Clerk,
    };
    let page = pages.iter().find(|page| page.slug == slug)?;
    let mut sections = page.sections_for(rules_lens)?;
    if page.dashboard_kind() == Some(rules::Kind::WhatsAppTimeline) {
        return (lens == PageLens::Lawyer).then(|| (page.clone(), sections));
    }
    if !sections.contains(&rules::dashboard::Section::ProjectCosts) {
        if let Some(invoice) = sections
            .iter()
            .position(|section| *section == rules::dashboard::Section::Invoice)
        {
            sections.insert(invoice + 1, rules::dashboard::Section::ProjectCosts);
        } else {
            sections.push(rules::dashboard::Section::ProjectCosts);
        }
    }
    Some((page.clone(), sections))
}

#[cfg(feature = "server")]
fn commit_not_found() {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::NOT_FOUND,
        None,
    );
}

/// The page's data for the caller, or a not-found view with a committed 404.
#[server]
#[cfg_attr(feature = "server", allow(clippy::too_many_lines))]
pub async fn get_matter_page() -> Result<MatterPageView, ServerFnError> {
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    let person_id = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::portal_project_list::PersonId>,
        _,
    >()
    .await
    .ok()
    .and_then(|axum::Extension(pid)| pid.0)
    .and_then(|raw| raw.parse::<uuid::Uuid>().ok());
    let Ok(axum::extract::Path((code, slug))) = dioxus_fullstack_core::FullstackContext::extract::<
        axum::extract::Path<(String, String)>,
        _,
    >()
    .await
    else {
        commit_not_found();
        return Ok(MatterPageView::not_found(role));
    };
    let store_role = match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        ViewerRole::Lawyer => store::persons::Role::Lawyer,
        ViewerRole::Clerk => store::persons::Role::Clerk,
        ViewerRole::Client => store::persons::Role::Client,
    };
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let Some(project) = store::projects::find_by_code(&application_store, &code)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
    else {
        commit_not_found();
        return Ok(MatterPageView::not_found(role));
    };
    // The same participation answer the show page dispatches on. No row is a
    // 404 for every tier here: a declared page is matter content, which the
    // unassigned-admin participation page never discloses.
    let Some(viewer) =
        store::access::matter_viewer(&application_store, person_id, store_role, project.id)
            .await
            .map_err(ServerFnError::new)?
    else {
        commit_not_found();
        return Ok(MatterPageView::not_found(role));
    };
    let preview =
        crate::client_preview::preview_for(Some(viewer), crate::client_preview::requested().await);
    let viewer = preview.map_or(viewer, crate::client_preview::ClientPreview::viewer);
    let lens = lens_for_viewer(viewer);
    let stored = store::matter_pages::list_for_project(&application_store, project.id)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    let synced_at = stored
        .first()
        .map(|page| page.synced_at.clone())
        .unwrap_or_default();
    let entries: Vec<rules::pages::PageEntry> = stored.into_iter().map(|page| page.entry).collect();
    let Some((page, sections)) = page_sections(&entries, &slug, lens) else {
        commit_not_found();
        return Ok(MatterPageView::not_found(role));
    };

    let query = dioxus_fullstack_core::FullstackContext::extract::<axum::extract::RawQuery, _>()
        .await
        .ok()
        .and_then(|axum::extract::RawQuery(query)| query)
        .unwrap_or_default();
    let engagement_handoff = if page.dashboard_kind() == Some(rules::Kind::LitigationPitch)
        && super::litigation_pitch::is_official(&application_store, project.id, &project.code)
            .await
            .map_err(ServerFnError::new)?
    {
        let prefix = if lens == PageLens::Client && preview.is_none() {
            "/portal"
        } else {
            "/app"
        };
        let path = engagement_handoff_href(prefix, &project.code, &entries, lens);
        Some(PageTab {
            label: "Engagement and billing".into(),
            href: preview.map_or_else(|| path.clone(), |preview| preview.href(&path)),
        })
    } else {
        None
    };
    let address = PageAddress {
        synced_at,
        slug: slug.clone(),
        draft: page.draft.clone(),
        sections: &sections,
        side: side_filter(&query),
        discovery: super::discovery::discovery_filter(&query),
        viewer_person_id: person_id,
    };
    let page_views = if engagement_handoff.is_some() {
        Vec::new()
    } else {
        let cx = build_page_context(
            &application_store,
            &project,
            lens,
            &page,
            address,
            &query,
            preview.is_some(),
        )
        .await?;
        sections
            .into_iter()
            .map(|section| super::load(section, &cx))
            .collect()
    };
    Ok(MatterPageView {
        preview,
        tabs: previewed(matter_tabs(&project.code, &entries, viewer), preview),
        engagement_handoff,
        code: project.code,
        matter_name: project.name,
        slug,
        title: page.title,
        lens,
        sections: page_views,
        role,
        logo: crate::app_chrome::app_logo_from_context().await,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        pinned_tabs: lawyer_pins(lens, project.id).await,
        shell_person: if lens == PageLens::Lawyer {
            crate::workspace_agenda::shell_person(&application_store, person_id, role).await?
        } else {
            None
        },
    })
}

#[cfg(feature = "server")]
fn engagement_handoff_href(
    prefix: &str,
    code: &str,
    pages: &[rules::pages::PageEntry],
    lens: PageLens,
) -> String {
    let engagement = pages.iter().find(|page| {
        page.dashboard_kind() == Some(rules::Kind::EngagementBillingRecords)
            && page_sections(pages, &page.slug, lens).is_some()
    });
    let target = engagement.map_or(MatterTab::Billing.segment(), |page| page.slug.as_str());
    format!("{prefix}/projects/{code}/{target}")
}

/// `tabs` with a client preview's `as` kept on every link, so moving between
/// sections stays in the preview.
#[must_use]
pub fn previewed(
    tabs: Vec<PageTab>,
    preview: Option<crate::client_preview::ClientPreview>,
) -> Vec<PageTab> {
    tabs.into_iter()
        .map(|tab| PageTab {
            href: preview.map_or_else(
                || tab.href.clone(),
                |preview| preview.href(&tab.href.replacen("/portal/", "/app/", 1)),
            ),
            ..tab
        })
        .collect()
}

#[cfg(feature = "server")]
async fn private_chart_context(
    project_id: uuid::Uuid,
    lens: PageLens,
    preview: bool,
) -> crate::private_chart::ChartSectionView {
    let csrf = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::csrf::CsrfToken>,
        _,
    >()
    .await
    .ok()
    .map(|axum::Extension(token)| token.0);
    crate::private_chart::section_view(project_id, lens, csrf.as_deref(), Some(preview))
}

/// The `side` value of a page's query string, e.g. `side=ours`.
#[must_use]
pub fn side_filter(query: &str) -> super::SideFilter {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == "side")
        .map_or_else(super::SideFilter::default, |(_, value)| {
            super::SideFilter::parse(value)
        })
}

#[cfg(feature = "server")]
async fn build_page_context(
    application_store: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
    lens: PageLens,
    page: &rules::pages::PageEntry,
    address: PageAddress<'_>,
    query: &str,
    preview: bool,
) -> Result<super::LoadContext, ServerFnError> {
    if page.dashboard_kind() == Some(rules::Kind::WhatsAppTimeline) {
        let mut context = super::LoadContext::empty(lens);
        context.synced_at = address.synced_at;
        context.slug = address.slug;
        context.whatsapp_timeline =
            load_whatsapp_timeline(application_store, project, page, query).await;
        return Ok(context);
    }
    let mut context = load_context(application_store, project, lens, address).await?;
    if lens == PageLens::Lawyer
        && page
            .sections_for(rules::dashboard::Lens::Lawyer)
            .is_some_and(|sections| sections.contains(&rules::dashboard::Section::ActivityLog))
    {
        let pg = store::postgres::PostgresDb::application()
            .await
            .map_err(crate::lawyer_project_detail::server_error)?;
        let zone = store::projects::calendar_timezone(application_store, project)
            .await
            .map_err(crate::lawyer_project_detail::server_error)?;
        context.hearing_activity = store::hearing_work::activity(&pg, project.id)
            .await
            .map_err(crate::lawyer_project_detail::server_error)?
            .into_iter()
            .map(|at| super::SectionRow {
                label: at.with_timezone(&zone).format("%B %-d, %Y").to_string(),
                detail: "Hearing outcome report filed".into(),
                status: String::new(),
            })
            .collect();
    }
    if lens == PageLens::Lawyer
        && page
            .sections_for(rules::dashboard::Lens::Lawyer)
            .is_some_and(|sections| {
                sections.contains(&rules::dashboard::Section::OpenFacts)
                    || sections.contains(&rules::dashboard::Section::ClaimsAndDefenses)
            })
    {
        let storage = consume_context::<std::sync::Arc<dyn cloud::StorageService>>();
        context.draft_overview = super::draft_overview::load(application_store, &storage, project)
            .await
            .map_err(ServerFnError::new)?;
    }
    if lens != PageLens::Clerk && page.dashboard_kind() == Some(rules::Kind::LitigationPitch) {
        let storage = consume_context::<std::sync::Arc<dyn cloud::StorageService>>();
        context.pitch = super::litigation_pitch::load(
            application_store,
            &storage,
            project.id,
            page.draft.as_deref(),
        )
        .await
        .map_err(ServerFnError::new)?;
    }
    context.private_chart = private_chart_context(project.id, lens, preview).await;
    Ok(context)
}

#[cfg(feature = "server")]
async fn load_whatsapp_timeline(
    application_store: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
    page: &rules::pages::PageEntry,
    query: &str,
) -> Option<String> {
    let id = page.document_revision.as_deref()?.parse().ok()?;
    let document = store::assets::find_by_id(application_store, id)
        .await
        .ok()??;
    if document.project_id != Some(project.id) || !store::evidence_shares::eligible(&document) {
        return None;
    }
    let storage = consume_context::<std::sync::Arc<dyn cloud::StorageService>>();
    let object = storage.get(&document.storage_key).await.ok()?;
    if store::assets::sha256_hex(&object.bytes) != document.sha256_hex {
        return None;
    }
    let text = std::str::from_utf8(&object.bytes).ok()?;
    if !crate::whatsapp_export::supported(text) {
        return None;
    }
    let offset = query
        .split('&')
        .find_map(|field| {
            let field = field.trim_start_matches('?');
            field
                .strip_prefix("page[offset]=")
                .or_else(|| field.strip_prefix("page%5Boffset%5D="))
                .or_else(|| field.strip_prefix("page%5boffset%5d="))
        })
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let base = format!("/app/projects/{}/{}", project.code, page.slug);
    let document_url = format!("/app/projects/{}/documents/{id}", project.code);
    let images: Vec<_> =
        store::evidence_shares::resolve_media(application_store, project.id, &page.media)
            .await
            .ok()?
            .into_iter()
            .map(|image| {
                let download = format!(
                    "/app/projects/{}/documents/{}/download",
                    project.code, image.id
                );
                crate::whatsapp_export::TimelineImage {
                    name: image.name,
                    at: image.at,
                    original_time: image.original_time,
                    preview: format!("{download}?inline=1"),
                    download,
                }
            })
            .collect();
    Some(format!(
        r#"<p><a href="{}/evidence-shares?timeline={}">Manage evidence invitations</a></p>{}"#,
        crate::html_escape::escape_attr(&document_url),
        crate::html_escape::escape_attr(&page.slug),
        crate::whatsapp_export::timeline_with_images(
            text,
            offset,
            &base,
            &format!("{document_url}/download"),
            &images,
        ),
    ))
}

/// Where the reader is: the stored page and the filters they asked for.
#[cfg(feature = "server")]
struct PageAddress<'a> {
    synced_at: String,
    slug: String,
    side: super::SideFilter,
    /// The page's `draft:` path, which names the Notation it renders.
    draft: Option<String>,
    sections: &'a [rules::dashboard::Section],
    discovery: super::DiscoveryFilter,
    /// The signed-in Person, whom firm work product is read as.
    viewer_person_id: Option<uuid::Uuid>,
}

/// Who is on the matter: the client Entity's name and each participant as
/// `(name, participation)`, in participation order.
#[cfg(feature = "server")]
struct MatterPeople {
    client_entity: String,
    team: Vec<(String, String)>,
}

#[cfg(feature = "server")]
impl MatterPeople {
    /// The names that file for our side: the client Entity and every client
    /// or lawyer participant.
    fn our_names(&self) -> Vec<String> {
        std::iter::once(self.client_entity.clone())
            .chain(
                self.team
                    .iter()
                    .filter(|(_, participation)| {
                        matches!(participation.as_str(), "client" | "lawyer")
                    })
                    .map(|(name, _)| name.clone()),
            )
            .filter(|name| !name.is_empty())
            .collect()
    }
}

#[cfg(feature = "server")]
async fn matter_people(
    application_store: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
) -> Result<MatterPeople, String> {
    let client_entity = store::entities::find_by_id(application_store, project.entity_id)
        .await
        .map_err(|e| e.to_string())?
        .map(|entity| entity.name)
        .unwrap_or_default();
    let rows = store::projects::participations_for_project(application_store, project.id)
        .await
        .map_err(|e| e.to_string())?;
    let ids: Vec<uuid::Uuid> = rows.iter().map(|row| row.person_id).collect();
    let people = store::persons::find_by_ids(application_store, &ids)
        .await
        .map_err(|e| e.to_string())?;
    let team = rows
        .into_iter()
        .filter_map(|row| {
            let person = people.iter().find(|person| person.id == row.person_id)?;
            Some((person.name.clone(), row.participation))
        })
        .collect();
    Ok(MatterPeople {
        client_entity,
        team,
    })
}

/// Each Project Reference as `(name, reason)`, oldest first.
#[cfg(feature = "server")]
async fn references(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
) -> Result<Vec<(String, String)>, String> {
    use store::relationships::Endpoint;

    let rows = store::project_references::for_project(application_store, project_id)
        .await
        .map_err(|e| e.to_string())?;
    let ids = |kind: Endpoint| -> Vec<uuid::Uuid> {
        rows.iter()
            .filter(|row| row.party.kind == kind)
            .map(|row| row.party.id)
            .collect()
    };
    let people = store::persons::find_by_ids(application_store, &ids(Endpoint::Person))
        .await
        .map_err(|e| e.to_string())?;
    let entities = store::entities::find_by_ids(application_store, &ids(Endpoint::Entity))
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let name = match row.party.kind {
                Endpoint::Person => people
                    .iter()
                    .find(|person| person.id == row.party.id)
                    .map(|person| person.name.clone()),
                Endpoint::Entity => entities
                    .iter()
                    .find(|entity| entity.id == row.party.id)
                    .map(|entity| entity.name.clone()),
            }?;
            Some((name, row.reason.clone()))
        })
        .collect())
}

/// Each data source a section reads, fetched once and scoped to `lens`. A
/// clerk never reaches documents, deadlines, the docket, or billing, so the
/// clerk lens loads none of them.
#[cfg(feature = "server")]
async fn load_context(
    application_store: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
    lens: PageLens,
    address: PageAddress<'_>,
) -> Result<super::LoadContext, ServerFnError> {
    use rules::dashboard::Section;

    let mut cx = super::LoadContext::empty(lens);
    let prefix = if lens == PageLens::Client {
        "/portal"
    } else {
        "/app"
    };
    cx.timeline.page_href = format!("{prefix}/projects/{}/{}", project.code, address.slug);
    cx.timeline.filter = address.side;
    cx.discovery.page_href.clone_from(&cx.timeline.page_href);
    cx.discovery.filter = address.discovery;
    cx.synced_at = address.synced_at;
    cx.slug = address.slug;
    if lens == PageLens::Clerk {
        return Ok(cx);
    }
    let storage = consume_context::<std::sync::Arc<dyn cloud::StorageService>>();
    let document_on_page = address.sections.contains(&Section::NotationDocument);
    cx.eligibility = super::eligibility::load(application_store, &storage, project.id, lens)
        .await
        .map_err(ServerFnError::new)?;
    cx.notations = super::notations::load_notations(
        application_store,
        &storage,
        &super::notations::NotationsSource {
            project_id: project.id,
            code: &project.code,
            draft: address.draft.as_deref(),
            lens,
            document_on_page,
            workstreams_on_page: address.sections.contains(&Section::WorkstreamCards),
        },
    )
    .await
    .map_err(ServerFnError::new)?;
    let assets = store::assets::for_project(application_store, project.id)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    load_page_engagement(
        application_store,
        &storage,
        project,
        &assets,
        address.draft.as_deref(),
        address.sections.contains(&Section::EngagementLetter),
        &mut cx,
    )
    .await?;
    load_docket(application_store, project, &assets, &mut cx)
        .await
        .map_err(ServerFnError::new)?;
    load_records(
        application_store,
        project.id,
        &project.code,
        assets,
        &mut cx,
    )
    .await
    .map_err(ServerFnError::new)?;
    if address.sections.contains(&Section::Invoice) {
        let client_lens = lens == PageLens::Client;
        cx.invoices = crate::portal_project_detail::invoice_views(
            application_store,
            project.id,
            &project.code,
            client_lens,
            client_lens && crate::app_chrome::request_brand().await.as_str() == project.brand,
        )
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    }
    cx.authorities.cards = super::authorities::derive::load(application_store, project.id, lens)
        .await
        .map_err(ServerFnError::new)?;
    // The relationship graph is the firm's conflicts record.
    if lens == PageLens::Lawyer {
        cx.graph = super::graph::derive::load(application_store, project)
            .await
            .map_err(ServerFnError::new)?;
        cx.outcome_projection =
            load_outcome_projection(application_store, project.id, address.viewer_person_id).await;
    }
    super::instruments::load_sections(
        application_store,
        Some(&storage),
        project,
        super::instruments::OnPage {
            draft: address.draft.as_deref(),
            document_on_page,
            signature_tracker_on_page: address.sections.contains(&Section::SignatureTracker),
        },
        &mut cx,
    )
    .await
    .map_err(ServerFnError::new)?;
    Ok(cx)
}

#[cfg(feature = "server")]
async fn load_page_engagement(
    application_store: &store::application_store::ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    project: &store::projects::Project,
    assets: &[store::assets::Asset],
    draft: Option<&str>,
    include_engagement: bool,
    cx: &mut super::LoadContext,
) -> Result<(), ServerFnError> {
    cx.page_draft =
        super::engagement::load_page_draft(application_store, storage, project.id, draft)
            .await
            .map_err(ServerFnError::new)?;
    if include_engagement {
        cx.engagement = super::engagement::load_letter_view(
            application_store,
            storage.as_ref(),
            project,
            assets,
            cx.lens,
            &cx.page_draft,
        )
        .await
        .map_err(ServerFnError::new)?;
    }
    Ok(())
}

/// The matter's projected profit, read as the signed-in lawyer. A store
/// that cannot answer marks the section unavailable rather than failing the
/// whole page; a reader the store does not count as firm-side sees the empty
/// state.
#[cfg(feature = "server")]
async fn load_outcome_projection(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    viewer: Option<uuid::Uuid>,
) -> super::OutcomeProjectionView {
    let unavailable = super::OutcomeProjectionView {
        unavailable: true,
        ..super::OutcomeProjectionView::default()
    };
    let Some(viewer) = viewer else {
        return super::OutcomeProjectionView::default();
    };
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return unavailable;
    };
    let today = chrono::Utc::now().date_naive();
    match store::matter_projections::for_project(application_store, &pg, viewer, project_id, today)
        .await
    {
        Ok(projection) => super::outcome_projection::derive::view(&projection),
        Err(store::matter_projections::MatterProjectionError::NotFirmSide) => {
            super::OutcomeProjectionView::default()
        }
        Err(_) => unavailable,
    }
}

/// The caption, the timeline, its fact strip and key dates, the deadline
/// board, the party roster, and the discovery pairs.
#[cfg(feature = "server")]
async fn load_docket(
    application_store: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
    assets: &[store::assets::Asset],
    cx: &mut super::LoadContext,
) -> Result<(), String> {
    let client_lens = cx.lens == PageLens::Client;
    let now = chrono::Utc::now();
    let deadlines = store::project_deadlines::list(application_store, project.id)
        .await
        .map_err(|e| e.to_string())?;
    let cases = store::cases::for_project(application_store, project.id)
        .await
        .map_err(|e| e.to_string())?;
    let entries = store::cases::docket_for_project(application_store, project.id)
        .await
        .map_err(|e| e.to_string())?;
    let people = matter_people(application_store, project).await?;
    let clocks =
        store::deadline_clocks::DeadlineClocks::for_matter(application_store, project, &deadlines)
            .await?;
    let matter = store::matter_captions::for_project(application_store, project.id)
        .await
        .map_err(|e| e.to_string())?
        .map(|caption| caption.matter);
    cx.caption = super::derive::caption(&cases, matter.as_ref(), &project.name);
    let docket = super::derive::docket(&super::derive::DocketInputs {
        cases: &cases,
        entries: &entries,
        deadlines: &deadlines,
        assets,
        our_names: &people.our_names(),
        code: &project.code,
        client_lens,
        now,
        clocks: Some(&clocks),
    });
    cx.deadlines = deadline_section_rows(&deadlines, now, cx.lens, Some(&clocks));
    // The service list and the references are the firm's conflicts record;
    // the client lens never loads them.
    let (services, references) = if client_lens {
        (Vec::new(), Vec::new())
    } else {
        (
            store::project_service::list(application_store, project.id)
                .await
                .map_err(|e| e.to_string())?,
            references(application_store, project.id).await?,
        )
    };
    cx.roster = super::derive::roster(&super::derive::RosterInputs {
        matter: matter.as_ref(),
        client_entity: &people.client_entity,
        team: &people.team,
        items: &docket.items,
        services: &services,
        references: &references,
        client_lens,
    });
    cx.discovery.pairs =
        super::discovery::derive::load(application_store, &cases, &people.our_names(), cx.lens)
            .await?;
    cx.timeline.items = docket.items;
    cx.facts = docket.facts;
    cx.key_dates = docket.key_dates;
    Ok(())
}

/// Files, e-filing receipts, and invoices.
#[cfg(feature = "server")]
async fn load_records(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    project_code: &str,
    assets: Vec<store::assets::Asset>,
    cx: &mut super::LoadContext,
) -> Result<(), String> {
    let client_lens = cx.lens == PageLens::Client;
    cx.receipts = super::derive::receipts(
        &store::efiling_transactions::list(application_store, project_id)
            .await
            .map_err(|e| e.to_string())?,
        &assets,
        client_lens,
    );
    // The evidence index is the firm's working view of its exhibits — never
    // carried on a client page.
    if cx.lens == PageLens::Lawyer {
        cx.evidence = super::evidence::derive::index(&assets, project_code);
    }
    cx.documents = assets
        .into_iter()
        // A client reads only what a lawyer marked client-visible, the same
        // rule the show page's document list applies.
        .filter(|asset| !client_lens || asset.visibility == store::documents::visibility::CLIENT)
        .map(|asset| super::SectionRow {
            label: asset
                .filename
                .clone()
                .or(asset.slug.clone())
                .unwrap_or_default(),
            detail: String::new(),
            status: String::new(),
        })
        .collect();
    cx.project_costs =
        load_project_costs(application_store, project_id, project_code, client_lens).await;
    Ok(())
}

#[cfg(feature = "server")]
pub(crate) async fn load_project_costs(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    project_code: &str,
    client_lens: bool,
) -> super::ProjectCostsView {
    let mut view = super::ProjectCostsView::default();
    match store::postgres::PostgresDb::from_env().await {
        Ok(pg) => {
            if !client_lens {
                if let Ok(positions) =
                    store::firm_journal::project_cost_positions(&pg, project_id).await
                {
                    view.journal = positions.into_iter().filter_map(journal_position).collect();
                } else {
                    view.journal_unavailable = true;
                }
            }
            let costs = if client_lens {
                store::project_costs::list_client_visible(application_store, &pg, project_id).await
            } else {
                store::project_costs::list_for_project(&pg, project_id).await
            };
            match costs {
                Ok(costs) => {
                    let mut totals = BTreeMap::<(String, String), i64>::new();
                    for cost in &costs {
                        let total = totals
                            .entry((cost.amount_status.clone(), cost.currency.clone()))
                            .or_default();
                        *total = total.saturating_add(cost.amount_cents);
                    }
                    view.totals = totals
                        .into_iter()
                        .map(
                            |((amount_status, currency), cents)| super::ProjectCostTotal {
                                amount_status,
                                currency,
                                amount: format!("{}.{:02}", cents / 100, cents % 100),
                            },
                        )
                        .collect();
                    view.rows = costs
                        .into_iter()
                        .map(|cost| {
                            let whole = cost.amount_cents / 100;
                            let fractional = cost.amount_cents % 100;
                            super::ProjectCostRow {
                                amount: format!("{} {}.{:02}", cost.currency, whole, fractional),
                                detail: format!(
                                    "{} · {} — {}",
                                    cost.occurred_on, cost.payee, cost.description
                                ),
                                status: format!("{} · {}", cost.amount_status, cost.billing_status),
                                receipt_href: format!(
                                    "{}/projects/{project_code}/documents/{}",
                                    if client_lens { "/portal" } else { "/app" },
                                    cost.receipt_document_id
                                ),
                            }
                        })
                        .collect();
                }
                Err(_) => view.unavailable = true,
            }
        }
        Err(_) => view.unavailable = true,
    }
    view
}

#[cfg(feature = "server")]
fn journal_position(
    position: store::firm_journal::CostPosition,
) -> Option<super::JournalCostPosition> {
    let store::firm_journal::Unit::Fiat { currency, decimals } = position.unit else {
        return None;
    };
    let scale = 10u128.checked_pow(u32::from(decimals))?;
    let format = |value: &str| -> Option<String> {
        let number: i128 = value.parse().ok()?;
        if decimals == 0 {
            return Some(number.to_string());
        }
        let sign = if number < 0 { "-" } else { "" };
        let magnitude = number.unsigned_abs();
        Some(format!(
            "{sign}{}.{:0width$}",
            magnitude / scale,
            magnitude % scale,
            width = usize::from(decimals)
        ))
    };
    Some(super::JournalCostPosition {
        currency,
        incurred: format(&position.incurred)?,
        reimbursed: format(&position.reimbursed)?,
        outstanding: format(&position.outstanding)?,
    })
}

/// The deadline rows a section shows on `lens`: open deadlines, soonest
/// first, each marked hard or soft, with a client seeing only those a lawyer
/// gave a client lead. A clerk sees none. The route and `navigator project
/// preview` both build their rows here, so the two cannot disagree about
/// what a lens shows.
#[cfg(feature = "server")]
#[must_use]
pub fn deadline_section_rows(
    deadlines: &[store::project_deadlines::Deadline],
    now: chrono::DateTime<chrono::Utc>,
    lens: PageLens,
    clocks: Option<&store::deadline_clocks::DeadlineClocks>,
) -> Vec<super::DeadlineCard> {
    if lens == PageLens::Clerk {
        return Vec::new();
    }
    super::derive::deadline_board(deadlines, now, lens == PageLens::Client, clocks)
}

/// [`MatterPageBody`] rendered to an HTML fragment. `navigator project
/// preview` draws its draft banner around this, so the local preview shows
/// the page the route renders, from the same components.
#[cfg(feature = "server")]
#[must_use]
pub fn render_matter_page_body(view: MatterPageView) -> String {
    let mut dom = VirtualDom::new_with_props(MatterPageBody, MatterPageBodyProps { view });
    dom.rebuild_in_place();
    dioxus_ssr::render(&dom)
}

/// The matter's page strip. Renders nothing when the matter declares no page
/// this reader has, so a matter without `pages:` keeps its show page as is.
#[component]
pub fn CaseNav(tabs: Vec<PageTab>, current: String, #[props(default)] workbench: bool) -> Element {
    if tabs.len() < 2 {
        return rsx! {};
    }
    let tabs: Vec<crate::components::Tab> = tabs
        .into_iter()
        .map(|tab| {
            let selected = tab.href == current;
            crate::components::Tab::new(tab.label, tab.href, selected)
        })
        .collect();
    rsx! { crate::components::Tabs { aria_label: "Matter pages".to_string(), tabs, show_label: workbench } }
}

/// A matter's pages in the prototype's tab strip (`nav.tabs`), for the client and clerk views; one page shows none.
pub fn tab_strip(tabs: &[PageTab], current: &str) -> Element {
    if tabs.len() < 2 {
        return rsx! {};
    }
    rsx! {
        nav { class: "tabs", "aria-label": "Matter pages",
            for tab in tabs.iter() {
                a { class: if tab.href == current { "on" } else { "" }, href: "{tab.href}",
                    "aria-current": (tab.href == current).then_some("page"), "{tab.label}" }
            }
        }
    }
}

/// Project title and shared navigation used by built-in and declared pages.
#[component]
pub fn MatterHeading(
    name: String,
    #[props(!optional)] code: Option<String>,
    tabs: Vec<PageTab>,
    current: String,
) -> Element {
    rsx! {
        h1 { class: "project-heading",
            span { "{name}" }
            if let Some(code) = code {
                span { class: "project-heading__code", "{code}" }
            }
        }
        CaseNav { tabs, current }
    }
}

/// The page body, prop-driven so SSR tests render it without a server future.
#[component]
pub fn MatterPageBody(view: MatterPageView) -> Element {
    let mut hydrated = use_signal(|| false);
    if view.title.is_empty() {
        return rsx! {
            main { id: "matter-page", class: "nav-theme", "data-matter-page-root": "true", "data-hydrated": "{hydrated}", onmounted: move |_| hydrated.set(true),
                h1 { "Not found" }
                p { "No page is available at this address." }
            }
        };
    }
    let prefix = if view.lens == PageLens::Client && view.preview.is_none() {
        "/portal"
    } else {
        "/app"
    };
    let current = format!("{prefix}/projects/{}/{}", view.code, view.slug);
    let heading_code = (view.lens != PageLens::Client).then(|| view.code.clone());
    rsx! {
        document::Title { "{view.matter_name} | {view.title}" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        if !view.tokens_href.is_empty() && view.preview.is_none() {
            document::Stylesheet { href: "{view.tokens_href}" }
        }
        crate::client_preview::MatterFrame { preview: view.preview, path: current.clone(), client: view.lens == PageLens::Client, code: view.code.clone(), logo: view.logo.clone(),
        div { id: "matter-page",
            "data-matter-page-root": "true",
            "data-hydrated": "{hydrated}",
            onmounted: move |_| hydrated.set(true),
            class: "nav-theme portal-detail",
            "data-lens": view.lens.as_str(),
            header { class: "page-header",
                MatterHeading { name: view.matter_name.clone(), code: heading_code, tabs: view.tabs.clone(),
                    current: view.preview.map_or_else(|| current.clone(), |preview| preview.href(&current)) }
            }
            h2 { "{view.title}" }
            if let Some(link) = view.engagement_handoff.as_ref() {
                p { "The engagement agreement is signed. " a { href: "{link.href}", "{link.label}" } }
            }
            for section in view.sections.iter() {
                SectionBody { view: section.clone() }
            }
        }
        }
    }
}

/// `/app/projects/{code}/{slug}`.
#[component]
pub fn MatterPage() -> Element {
    let resource = use_server_future(get_matter_page)?;
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        _ => MatterPageView::not_found(ViewerRole::default()),
    };
    if view.lens == PageLens::Lawyer && !view.title.is_empty() {
        return rsx! { crate::matter_redesign::MatterPageInShell { view } };
    }
    rsx! { MatterPageBody { view } }
}

#[cfg(test)]
mod tests {
    use super::{MatterPageBody, MatterPageView, PageTab};
    use crate::people::ViewerRole;
    use crate::sections::{NoteView, PageLens, SectionView};
    use dioxus::prelude::*;

    fn render(view: MatterPageView) -> String {
        let mut dom =
            VirtualDom::new_with_props(MatterPageBody, super::MatterPageBodyProps { view });
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    fn view() -> MatterPageView {
        MatterPageView {
            code: "sample-litigation".into(),
            engagement_handoff: None,
            matter_name: "Cruller v. Prine".into(),
            slug: "timeline".into(),
            title: "Case timeline".into(),
            lens: PageLens::Client,
            sections: vec![
                SectionView::KeyDatesStrip(Vec::new()),
                SectionView::BoundaryNote(NoteView {
                    text: "A summary.".into(),
                }),
            ],
            tabs: vec![
                PageTab {
                    label: "Overview".into(),
                    href: "/app/projects/sample-litigation".into(),
                },
                PageTab {
                    label: "Case timeline".into(),
                    href: "/app/projects/sample-litigation/timeline".into(),
                },
            ],
            role: ViewerRole::Client,
            logo: None,
            tokens_href: String::new(),
            preview: None,
            shell_person: None,
            pinned_tabs: Vec::new(),
        }
    }

    #[test]
    fn a_page_renders_its_sections_in_declared_order_under_its_tabs() {
        let html = render(view());
        let dates = html.find("data-section=\"key_dates_strip\"").unwrap();
        let note = html.find("data-section=\"boundary_note\"").unwrap();
        assert!(dates < note, "declared order: {html}");
        assert!(html.contains("data-lens=\"client\""), "{html}");
        assert!(!html.contains("project-heading__code"), "{html}");
        assert!(html.contains("aria-current=\"page\""), "{html}");
        assert!(
            html.contains("href=\"/app/projects/sample-litigation\""),
            "{html}"
        );
    }

    #[test]
    fn a_tab_is_addressed_by_its_path_and_round_trips() {
        use super::MatterTab;
        assert_eq!(
            MatterTab::from_path("/app/projects/m"),
            Some(MatterTab::Overview)
        );
        assert_eq!(
            MatterTab::from_path("/app/projects/m/"),
            Some(MatterTab::Overview)
        );
        for tab in std::iter::once(MatterTab::Overview).chain(MatterTab::ROUTED) {
            assert_eq!(MatterTab::from_path(&tab.href("m")), Some(tab), "{tab:?}");
        }
        // A declared page, a deeper path, and another surface are not tabs.
        for path in [
            "/app/projects/m/timeline",
            "/app/projects/m/documents/abc",
            "/app/projects",
            "/app/inbox/m",
        ] {
            assert_eq!(MatterTab::from_path(path), None, "{path}");
        }
    }

    #[test]
    fn a_not_found_view_renders_no_matter_content() {
        let mut missing = view();
        missing.title = String::new();
        let html = render(missing);
        assert!(html.contains("Not found"), "{html}");
        assert!(!html.contains("Cruller"), "{html}");
    }

    #[cfg(feature = "server")]
    mod lens {
        use super::super::{page_sections, page_tabs};
        use crate::sections::PageLens;
        use rules::dashboard::Section;
        use rules::pages::PageEntry;
        use std::collections::BTreeMap;

        fn pages() -> Vec<PageEntry> {
            let mut timeline = BTreeMap::new();
            timeline.insert(
                "lawyer".to_string(),
                ["deadline_board", "boundary_note", "provenance_statement"]
                    .map(String::from)
                    .to_vec(),
            );
            timeline.insert(
                "client".to_string(),
                ["key_dates_strip", "boundary_note", "provenance_statement"]
                    .map(String::from)
                    .to_vec(),
            );
            let mut billing = BTreeMap::new();
            billing.insert(
                "lawyer".to_string(),
                [
                    "engagement_letter",
                    "invoice",
                    "prebill_review",
                    "boundary_note",
                    "provenance_statement",
                ]
                .map(String::from)
                .to_vec(),
            );
            vec![
                PageEntry {
                    slug: "timeline".into(),
                    kind: "docket_deadline_board".into(),
                    title: "Case timeline".into(),
                    draft: None,
                    document_revision: None,
                    media: Vec::new(),
                    lenses: timeline,
                },
                PageEntry {
                    slug: "engagement".into(),
                    kind: "engagement_billing_records".into(),
                    title: "Engagement and billing".into(),
                    draft: None,
                    document_revision: None,
                    media: Vec::new(),
                    lenses: billing,
                },
            ]
        }

        #[test]
        fn whatsapp_page_does_not_expose_a_client_face_or_add_costs() {
            let mut page = pages().remove(0);
            page.kind = "whatsapp_timeline".into();
            page.lenses
                .insert("lawyer".into(), vec!["whatsapp_timeline".into()]);
            let slug = page.slug.clone();
            assert!(page_sections(std::slice::from_ref(&page), &slug, PageLens::Client).is_none());
            let (_, sections) = page_sections(&[page], &slug, PageLens::Lawyer).unwrap();
            assert_eq!(sections, [rules::dashboard::Section::WhatsAppTimeline]);
        }

        #[test]
        fn a_client_sees_only_client_lens_sections() {
            let (_, sections) = page_sections(&pages(), "timeline", PageLens::Client).unwrap();
            assert_eq!(
                sections,
                [
                    Section::KeyDatesStrip,
                    Section::BoundaryNote,
                    Section::ProvenanceStatement,
                    Section::ProjectCosts,
                ]
            );
            assert!(!sections.contains(&Section::DeadlineBoard));
        }

        #[test]
        fn receipt_backed_costs_follow_invoices_for_both_lenses() {
            let mut pages = pages();
            pages
                .iter_mut()
                .find(|page| page.slug == "engagement")
                .unwrap()
                .lenses
                .insert(
                    "client".to_string(),
                    ["invoice", "boundary_note", "provenance_statement"]
                        .map(String::from)
                        .to_vec(),
                );
            for lens in [PageLens::Client, PageLens::Lawyer] {
                let (_, sections) = page_sections(&pages, "engagement", lens).unwrap();
                let invoice = sections
                    .iter()
                    .position(|section| *section == Section::Invoice)
                    .unwrap();
                assert_eq!(sections.get(invoice + 1), Some(&Section::ProjectCosts));
                assert_eq!(
                    sections
                        .iter()
                        .filter(|section| **section == Section::ProjectCosts)
                        .count(),
                    1
                );
            }
        }

        #[test]
        fn receipt_backed_costs_are_present_when_page_has_no_invoice_section() {
            let pages = pages();
            let (_, sections) = page_sections(&pages, "timeline", PageLens::Client).unwrap();
            assert_eq!(sections.last(), Some(&Section::ProjectCosts));
            assert_eq!(
                sections
                    .iter()
                    .filter(|section| **section == Section::ProjectCosts)
                    .count(),
                1
            );
        }

        #[test]
        fn a_page_without_this_lens_and_an_unknown_slug_are_not_found() {
            assert!(page_sections(&pages(), "engagement", PageLens::Client).is_none());
            assert!(page_sections(&pages(), "nope", PageLens::Lawyer).is_none());
        }

        #[test]
        fn tabs_lead_with_the_show_page_and_list_only_this_lens() {
            let client: Vec<String> = page_tabs("m", &pages(), PageLens::Client)
                .into_iter()
                .map(|tab| tab.href)
                .collect();
            assert_eq!(client, ["/app/projects/m", "/app/projects/m/timeline"]);
            let lawyer = page_tabs("m", &pages(), PageLens::Lawyer);
            assert_eq!(lawyer.len(), 3);
            assert_eq!(lawyer[2].label, "Engagement and billing");
        }

        #[test]
        fn declared_pages_follow_overview_and_each_viewer_gets_their_own_tools() {
            use super::super::matter_tabs;
            use store::access::MatterViewer;
            let hrefs = |viewer| -> Vec<String> {
                matter_tabs("m", &pages(), viewer)
                    .into_iter()
                    .map(|tab| tab.href)
                    .collect()
            };
            let workbench = [
                "/app/projects/m",
                "/app/projects/m/deadlines",
                "/app/projects/m/tasks",
                "/app/projects/m/timeline",
                "/app/projects/m/engagement",
                "/app/projects/m/onboarding",
                "/app/projects/m/billing",
                "/app/projects/m/communications",
                "/app/projects/m/documents",
                "/app/projects/m/participants",
                "/app/projects/m/contacts",
                "/app/projects/m/matter-timeline",
                "/app/projects/m/court-docket",
                "/app/projects/m/matter-notes",
                "/app/projects/m/matter-calendar",
                "/app/projects/m/answers",
                "/app/projects/m/time-expenses",
                "/app/projects/m/invoice-transactions",
            ];
            assert_eq!(hrefs(MatterViewer::Lawyer), workbench);
            assert_eq!(hrefs(MatterViewer::LawyerDri), workbench);
            assert_eq!(
                hrefs(MatterViewer::Clerk),
                [
                    "/app/projects/m",
                    "/app/projects/m?review=court-dates",
                    "/app/projects/m/inbox",
                ]
            );
            assert_eq!(
                hrefs(MatterViewer::ClientDri),
                [
                    "/portal/projects/m",
                    "/portal/projects/m/timeline",
                    "/portal/projects/m/matter-timeline",
                    "/portal/projects/m/documents",
                    "/portal/projects/m/billing",
                    "/portal/projects/m/answers",
                    "/portal/projects/m/testimonial"
                ]
            );
            assert_eq!(
                hrefs(MatterViewer::Client),
                [
                    "/portal/projects/m",
                    "/portal/projects/m/timeline",
                    "/portal/projects/m/matter-timeline",
                    "/portal/projects/m/documents",
                    "/portal/projects/m/billing",
                    "/portal/projects/m/answers"
                ]
            );
        }

        #[test]
        fn the_tab_labels_are_the_titles_y021_reserves() {
            use super::super::MatterTab;
            assert_eq!(MatterTab::Overview.label(), rules::pages::SHOW_PAGE_TITLE);
            let builtins: Vec<&str> = MatterTab::ROUTED.iter().map(|tab| tab.label()).collect();
            assert_eq!(builtins, rules::pages::BUILTIN_TAB_TITLES);
        }

        #[test]
        fn a_page_shadowed_by_a_built_in_route_is_left_out_of_the_strip() {
            use super::super::matter_tabs;
            let mut pages = pages();
            pages[1].slug = "billing".into();
            let hrefs: Vec<String> = matter_tabs("m", &pages, store::access::MatterViewer::Lawyer)
                .into_iter()
                .map(|tab| tab.href)
                .collect();
            assert_eq!(
                hrefs
                    .iter()
                    .filter(|href| href.as_str() == "/app/projects/m/billing")
                    .count(),
                1,
                "only the built-in Billing tab: {hrefs:?}"
            );
            let labels: Vec<String> = matter_tabs("m", &pages, store::access::MatterViewer::Lawyer)
                .into_iter()
                .map(|tab| tab.label)
                .collect();
            assert!(
                !labels.contains(&"Engagement and billing".to_string()),
                "{labels:?}"
            );
        }

        #[test]
        fn every_routed_segment_is_a_slug_no_page_may_declare() {
            for tab in super::super::MatterTab::ROUTED {
                assert!(
                    rules::pages::RESERVED_SLUGS.contains(&tab.segment()),
                    "`{}` routes a built-in, so a page slug must not shadow it",
                    tab.segment()
                );
            }
        }
    }
}
