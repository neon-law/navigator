//! The firm's Documents page in the prototype's layout (`guieb-shook/navigator/v1/docs.js`, `hub` and `render`).
//!
//! - **By matter:** every matter as a folder, with its folders, subfolders and files beneath, each folder folding
//!   open like Finder, with Expand all, Collapse all and search. The six standard folders always show. A folder
//!   outside the standard set, a top folder nested inside another, and a file loose at the top level are flagged, so
//!   the tree can be checked against each matter's `documents/` folder.
//! - **Recent:** the newest documents across the matters, filtered by matter, folder, file type and visibility.
//! - **Drafts:** the Word drafts in each matter's Work Product.
//!
//! Counts sit at the top: files, added this week, drafts, and what the client can see.

use chrono::NaiveDate;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::redesign::ic;

pub const DOCUMENTS: &str = "/app/documents";

/// The six standard top folders (Costs among them since 2026-12-05), in the order the tree shows them.
pub(crate) const TOP: [&str; 6] = [
    "Client Production",
    "Correspondence (Served)",
    "Costs",
    "Docket Filings",
    "Engagement",
    "Work Product",
];

/// Every top folder name the standard layout uses, the six above and the
/// optional ones a matter may also hold, plus the sibling folders whose own
/// rules key to the slug. A document in any other top folder sits in one of
/// the Project's own folders.
const STANDARD_TOP: [&str; 17] = [
    "Client Production",
    "Correspondence (Served)",
    "Costs",
    "Docket Filings",
    "Engagement",
    "Work Product",
    "Emails",
    "Mail (Correspondence)",
    "Discovery",
    "Discovery (Served)",
    "Court Rules",
    "onboarding",
    "offboarding",
    "invoices",
    "cases",
    "rules",
    "mail",
];

/// Whether any document sits in a top folder the Project laid out for
/// itself, outside the standard layout.
pub(crate) fn uses_own_folders(docs: &[DocRow]) -> bool {
    docs.iter().any(|doc| {
        let top = doc.folder.split('/').next().unwrap_or_default();
        !top.is_empty() && !STANDARD_TOP.contains(&top)
    })
}

/// One document, as the page lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocRow {
    /// The operative revision's asset id.
    pub id: String,
    pub matter: String,
    pub name: String,
    /// The folder path under the matter's `documents/`; empty for a file at the top level.
    pub folder: String,
    /// The lowercase extension, for the file-type chip.
    pub ext: String,
    pub date: Option<NaiveDate>,
    /// Whether the client can see it.
    pub client: bool,
}

impl DocRow {
    /// A Word document in Work Product is a draft (the prototype's rule).
    pub(crate) fn is_draft(&self) -> bool {
        self.ext == "docx"
            && (self.folder == "Work Product" || self.folder.starts_with("Work Product/"))
    }

    fn href(&self) -> String {
        format!("/app/projects/{}/documents/{}", self.matter, self.id)
    }
}

/// Split `documents_path()` into its folder and file name.
pub(crate) fn split_path(path: &str) -> (String, String) {
    match path.rsplit_once('/') {
        Some((folder, name)) => (folder.to_string(), name.to_string()),
        None => (String::new(), path.to_string()),
    }
}

/// A folder in one matter's tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Folder {
    pub name: String,
    pub path: String,
    pub kids: Vec<Folder>,
    pub files: Vec<DocRow>,
}

impl Folder {
    fn count(&self) -> usize {
        self.files.len() + self.kids.iter().map(Folder::count).sum::<usize>()
    }

    fn node(&mut self, path: &str) -> &mut Folder {
        let mut cur = self;
        let mut acc = String::new();
        for seg in path.split('/').filter(|s| !s.is_empty()) {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(seg);
            let at = cur
                .kids
                .iter()
                .position(|k| k.name == seg)
                .unwrap_or_else(|| {
                    cur.kids.push(Folder {
                        name: seg.to_string(),
                        path: acc.clone(),
                        ..Folder::default()
                    });
                    cur.kids.len() - 1
                });
            cur = &mut cur.kids[at];
        }
        cur
    }

    fn sort(&mut self) {
        let rank = |name: &str| TOP.iter().position(|t| *t == name).unwrap_or(TOP.len());
        self.kids
            .sort_by(|a, b| (rank(&a.name), &a.name).cmp(&(rank(&b.name), &b.name)));
        self.files.sort_by(|a, b| a.name.cmp(&b.name));
        self.kids.iter_mut().for_each(Folder::sort);
    }

    fn matches(&self, term: &str) -> bool {
        self.files
            .iter()
            .any(|f| f.name.to_lowercase().contains(term))
            || self.kids.iter().any(|k| k.matches(term))
    }
}

/// A Project's tree: every folder that holds a document. A Project on the
/// standard layout also shows the six standard folders when they are empty;
/// a Project that lays out its own folders shows only its own, because its
/// folders match what the Project is (Waleed, 2026-12-11).
pub(crate) fn tree(docs: &[DocRow]) -> Folder {
    let mut root = Folder::default();
    if !uses_own_folders(docs) {
        for top in TOP {
            root.node(top);
        }
    }
    for doc in docs {
        root.node(&doc.folder).files.push(doc.clone());
    }
    root.sort();
    root
}

/// A standard top folder nested inside another, the mark a whole-tree sync
/// leaves. Any top folder a Project lays out for itself is fine. `depth` is
/// the folder's depth within the matter, 0 for a top folder.
pub(crate) fn flag(name: &str, depth: usize) -> Option<&'static str> {
    if depth > 0 && TOP.contains(&name) {
        Some("Top folder nested inside another")
    } else {
        None
    }
}

/// One matter's section of the page. `docs` holds only the files the page renders: none for a closed matter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MatterDocs {
    code: String,
    name: String,
    /// Every file the matter holds, rendered or not.
    count: usize,
    /// Whether the matter's tree renders: it is the selected matter, or a search is running.
    open: bool,
    docs: Vec<DocRow>,
}

/// The four counts above the list, across every matter in scope.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct DocStats {
    files: usize,
    added: usize,
    drafts: usize,
    client: usize,
}

/// The newest files the Recent and Drafts views list.
#[cfg(any(feature = "server", test))]
const LISTED: usize = 60;
/// The most matching files a search across every matter renders.
#[cfg(any(feature = "server", test))]
const SEARCHED: usize = 500;

/// The page's filters, from the query string.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocFilters {
    /// `matter`, `recent` or `drafts`.
    pub view: String,
    pub term: String,
    pub matter: String,
    pub folder: String,
    pub kind: String,
    pub vis: String,
    /// `Some(true)` after Expand all, `Some(false)` after Collapse all.
    pub expand: Option<bool>,
    pub firm: Option<Uuid>,
}

impl DocFilters {
    fn href(&self, change: impl FnOnce(&mut Self)) -> String {
        let mut next = self.clone();
        change(&mut next);
        let mut query = vec![format!("view={}", next.view)];
        for (key, value) in [
            ("term", &next.term),
            ("matter", &next.matter),
            ("folder", &next.folder),
            ("type", &next.kind),
            ("vis", &next.vis),
        ] {
            if !value.is_empty() {
                query.push(format!("{key}={}", encode(value)));
            }
        }
        if let Some(expand) = next.expand {
            query.push(format!("expand={}", u8::from(expand)));
        }
        if let Some(firm) = next.firm {
            query.push(format!("firm={firm}"));
        }
        format!("{DOCUMENTS}?{}", query.join("&"))
    }
}

use crate::people::encode;

/// The firm's Documents page.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentsPage {
    shell: crate::inbox::InboxShell,
    role: crate::people::ViewerRole,
    logo: Option<crate::components::AppLogo>,
    filters: DocFilters,
    stats: DocStats,
    /// Every file type in scope, for the type filter.
    kinds: Vec<String>,
    /// The six standard top folders, then every other top folder a document
    /// in scope sits in, for the folder filter.
    folders: Vec<String>,
    matters: Vec<MatterDocs>,
    active_matter_codes: Vec<String>,
    /// The Recent or Drafts rows, newest first, at most [`LISTED`].
    listed: Vec<DocRow>,
    /// How many files the view or search matched, rendered or not.
    matched: usize,
}

/// What the page renders from every matter's documents.
///
/// The page is rendered whole and buffered under a size cap, so it carries only the rows it shows rather than every
/// file in the firm: a closed matter is one row with its count, a search renders its first [`SEARCHED`] matches, and
/// the Recent and Drafts views their newest [`LISTED`].
#[cfg(any(feature = "server", test))]
fn page_content(
    all: Vec<(String, String, Vec<DocRow>)>,
    filters: &DocFilters,
    today: NaiveDate,
) -> (DocStats, Vec<String>, Vec<MatterDocs>, Vec<DocRow>, usize) {
    let week_ago = today - chrono::Days::new(7);
    let docs = || all.iter().flat_map(|(_, _, docs)| docs.iter());
    let stats = DocStats {
        files: docs().count(),
        added: docs()
            .filter(|d| d.date.is_some_and(|x| x >= week_ago))
            .count(),
        drafts: docs().filter(|d| d.is_draft()).count(),
        client: docs().filter(|d| d.client).count(),
    };
    let mut kinds: Vec<String> = docs()
        .map(|d| d.ext.clone())
        .filter(|e| !e.is_empty())
        .collect();
    kinds.sort_unstable();
    kinds.dedup();
    let term = filters.term.to_lowercase();
    let named = |d: &DocRow| term.is_empty() || d.name.to_lowercase().contains(&term);
    if filters.view != "matter" {
        let drafts = filters.view == "drafts";
        let mut list: Vec<DocRow> = docs()
            .filter(|d| !drafts || d.is_draft())
            .filter(|d| filters.matter.is_empty() || d.matter == filters.matter)
            .filter(|d| {
                filters.folder.is_empty()
                    || d.folder.split('/').next() == Some(filters.folder.as_str())
            })
            .filter(|d| filters.kind.is_empty() || d.ext == filters.kind)
            .filter(|d| filters.vis.is_empty() || (filters.vis == "client") == d.client)
            .filter(|d| named(d))
            .cloned()
            .collect();
        list.sort_by(|a, b| (b.date, &a.name).cmp(&(a.date, &b.name)));
        let matched = list.len();
        list.truncate(LISTED);
        let matters = all
            .into_iter()
            .map(|(code, name, docs)| MatterDocs {
                code,
                name,
                count: docs.len(),
                open: false,
                docs: Vec::new(),
            })
            .collect();
        return (stats, kinds, matters, list, matched);
    }
    let mut matched = 0;
    let mut room = SEARCHED;
    let matters = all
        .into_iter()
        .map(|(code, name, docs)| {
            let count = docs.len();
            let open = filters.matter == code || !term.is_empty();
            let docs: Vec<DocRow> = if !open {
                Vec::new()
            } else if term.is_empty() {
                docs
            } else {
                let hits: Vec<DocRow> = docs.into_iter().filter(|d| named(d)).collect();
                matched += hits.len();
                let kept: Vec<DocRow> = hits.into_iter().take(room).collect();
                room -= kept.len();
                kept
            };
            MatterDocs {
                code,
                name,
                count,
                open,
                docs,
            }
        })
        .collect();
    (stats, kinds, matters, Vec::new(), matched)
}

#[server]
pub async fn load_documents_page() -> Result<DocumentsPage, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(load_documents_page_data())).await
}

/// A matter's documents, each at its current revision.
/// The date a document's row shows: when it was published, else when it was received.
#[cfg(feature = "server")]
pub(crate) fn asset_date(doc: &store::assets::Asset) -> Option<NaiveDate> {
    doc.published_at
        .as_deref()
        .or(doc.received_at.as_deref())
        .and_then(|s| s.get(..10))
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
}

#[cfg(feature = "server")]
pub(crate) async fn matter_docs(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
    code: &str,
) -> Result<Vec<DocRow>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    Ok(store::assets::grouped_for_project(db, project_id)
        .await
        .map_err(server_error)?
        .into_iter()
        .map(|group| {
            let doc = group.current;
            let (folder, name) = split_path(&doc.documents_path());
            let ext = name
                .rsplit_once('.')
                .map(|(_, e)| e.to_lowercase())
                .unwrap_or_default();
            let date = asset_date(&doc);
            DocRow {
                id: doc.id.to_string(),
                matter: code.to_string(),
                name,
                folder,
                ext,
                date,
                client: doc.visibility == "client",
            }
        })
        .collect())
}

#[cfg(feature = "server")]
async fn load_documents_page_data() -> Result<DocumentsPage, ServerFnError> {
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Query {
        view: Option<String>,
        term: Option<String>,
        matter: Option<String>,
        folder: Option<String>,
        #[serde(rename = "type")]
        kind: Option<String>,
        vis: Option<String>,
        expand: Option<String>,
        /// The old page's `?project=`, kept so links into it still land on that matter.
        project: Option<String>,
    }
    let db = consume_context::<store::application_store::ApplicationStore>();
    let scope = crate::workspace_agenda::project_scope(&db).await?;
    let axum::extract::Query(query) =
        FullstackContext::extract::<axum::extract::Query<Query>, _>().await?;
    let view = match query.view.as_deref() {
        Some("recent") => "recent",
        Some("drafts") => "drafts",
        _ => "matter",
    };
    let mut projects: Vec<_> = scope
        .projects
        .iter()
        .filter(|p| p.status != "closed")
        .collect();
    projects.sort_by(|a, b| (&a.name, &a.code).cmp(&(&b.name, &b.code)));
    let active = store::projects::active_project_ids(&scope.projects)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    let active_matter_codes = projects
        .iter()
        .filter(|p| active.contains(&p.id))
        .map(|p| p.code.clone())
        .collect();
    let mut all = Vec::new();
    for project in projects {
        all.push((
            project.code.clone(),
            project.name.clone(),
            matter_docs(&db, project.id, &project.code).await?,
        ));
    }
    let filters = DocFilters {
        view: view.into(),
        term: query.term.unwrap_or_default().trim().to_string(),
        matter: query.matter.or(query.project).unwrap_or_default(),
        folder: query.folder.unwrap_or_default(),
        kind: query.kind.unwrap_or_default(),
        vis: query.vis.unwrap_or_default(),
        expand: query.expand.as_deref().map(|e| e == "1"),
        firm: scope.firm,
    };
    let folders = folder_choices(all.iter().flat_map(|(_, _, docs)| docs.iter()));
    let (stats, kinds, matters, listed, matched) =
        page_content(all, &filters, chrono::Utc::now().date_naive());
    Ok(DocumentsPage {
        shell: crate::inbox::inbox_shell(scope.role).await,
        role: scope.role,
        logo: crate::app_chrome::app_logo_from_context().await,
        filters,
        stats,
        kinds,
        folders,
        matters,
        active_matter_codes,
        listed,
        matched,
    })
}

/// The folder filter's choices: the six standard top folders, then every
/// other top folder a document sits in, by name.
#[cfg(any(feature = "server", test))]
fn folder_choices<'a>(docs: impl Iterator<Item = &'a DocRow>) -> Vec<String> {
    let mut own: Vec<String> = docs
        .filter_map(|doc| doc.folder.split('/').next())
        .filter(|top| !top.is_empty() && !TOP.contains(top))
        .map(str::to_string)
        .collect();
    own.sort_unstable();
    own.dedup();
    TOP.iter()
        .map(|top| (*top).to_string())
        .chain(own)
        .collect()
}

const FOLDER_SVG: &str = r#"<svg viewBox="0 0 24 24" fill="currentColor"><path d="M3 7a2 2 0 0 1 2-2h4.2a2 2 0 0 1 1.4.6L12 7h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>"#;
const BRIEF_SVG: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><rect x="3" y="7" width="18" height="13" rx="2"/><path d="M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2"/></svg>"#;
const WARN_SVG: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 4 2.5 20h19z"/><path d="M12 10v4M12 17h.01"/></svg>"#;

fn flag_chip(text: &str) -> Element {
    rsx! { span { class: "dt-flag", title: "{text}", span { dangerous_inner_html: WARN_SVG } "{text}" } }
}

/// What a file row ends with: nothing on the Documents page, the file's menu on a matter's Documents tab.
pub(crate) type FileEnd<'a> = &'a dyn Fn(&DocRow) -> Element;

fn no_end(_: &DocRow) -> Element {
    rsx! { span {} }
}

fn file_row(doc: &DocRow, depth: usize, loose: bool, end: FileEnd) -> Element {
    let chip = doc.ext.to_uppercase().chars().take(4).collect::<String>();
    rsx! {
        // A div, not a link, so the row can end in a menu; the name is the link and the whole row opens it.
        div { class: "dt-row dt-file", style: "--d:{depth}", "data-href": "{doc.href()}",
            span { class: "dt-name",
                span { class: "dt-chev" }
                span { class: "ft {doc.ext}", "{chip}" }
                a { class: "dt-fname", href: "{doc.href()}", "{doc.name}" }
                if loose { {flag_chip("Loose at the top level")} }
            }
            span { class: "dt-c hide-sm", {doc.date.map(|d| d.format("%b %-d, %Y").to_string()).unwrap_or_default()} }
            span { class: "dt-c hide-sm",
                span { class: if doc.client { "tag green" } else { "tag grey" }, if doc.client { "Client can see" } else { "Internal" } }
            }
            span { class: "dt-c small muted", if doc.is_draft() { "Draft" } }
            {end(doc)}
        }
    }
}

/// A folder's rows: its subfolders (each a fold of its own), then its files. `depth` is the indent on screen and
/// `level` the folder's depth within the matter.
fn folder_rows(
    folder: &Folder,
    depth: usize,
    level: usize,
    filters: &DocFilters,
    end: FileEnd,
) -> Element {
    let term = filters.term.to_lowercase();
    rsx! {
        for kid in folder.kids.iter().filter(|k| term.is_empty() || k.matches(&term)) {
            {folder_fold(kid, depth, level, filters, end)}
        }
        for doc in folder.files.iter().filter(|f| term.is_empty() || f.name.to_lowercase().contains(&term)) {
            {file_row(doc, depth, level == 0, end)}
        }
    }
}

fn folder_fold(
    folder: &Folder,
    depth: usize,
    level: usize,
    filters: &DocFilters,
    end: FileEnd,
) -> Element {
    let count = folder.count();
    // A link to a folder (`?folder=Docket Filings/pleadings`) opens the folds down to it.
    let on_path = !filters.folder.is_empty()
        && (filters.folder == folder.path
            || filters.folder.starts_with(&format!("{}/", folder.path)));
    let open = !filters.term.is_empty() || filters.expand == Some(true) || on_path;
    let has_content = !folder.kids.is_empty() || !folder.files.is_empty();
    rsx! {
        details { class: "dt-fold", open,
            summary { class: "dt-row dt-folder", style: "--d:{depth}",
                span { class: "dt-name",
                    span { class: "dt-chev", if has_content { {ic("right")} } }
                    span { class: "dt-fi", dangerous_inner_html: FOLDER_SVG }
                    b { "{folder.name}" }
                    if count > 0 { span { class: "dt-n", "{count}" } } else { span { class: "dt-n muted", "Empty" } }
                    if let Some(text) = flag(&folder.name, level) { {flag_chip(text)} }
                }
                span { class: "dt-c hide-sm" }
                span { class: "dt-c hide-sm" }
                span { class: "dt-c" }
                span {}
            }
            {folder_rows(folder, depth + 1, level + 1, filters, end)}
        }
    }
}

/// The tree's file-name search, on the Documents page and on a matter's Documents tab.
fn search_box(term: &str) -> Element {
    rsx! {
        input { class: "field", r#type: "search", name: "term", value: "{term}", placeholder: "Search file names",
            "aria-label": "Search file names", style: "max-width:300px" }
    }
}

fn by_matter(page: &DocumentsPage) -> Element {
    let filters = &page.filters;
    let searching = !filters.term.is_empty();
    let total: usize = page.matters.iter().map(|m| m.count).sum();
    let shown: usize = page.matters.iter().map(|m| m.docs.len()).sum();
    let expand_all = filters.href(|f| f.expand = Some(true));
    let collapse_all = filters.href(|f| {
        f.expand = Some(false);
        f.term.clear();
        f.matter.clear();
    });
    rsx! {
        div { class: "card dt",
            form { class: "dt-bar", method: "get", action: DOCUMENTS, role: "search",
                input { r#type: "hidden", name: "view", value: "matter" }
                if let Some(firm) = filters.firm { input { r#type: "hidden", name: "firm", value: "{firm}" } }
                {search_box(&filters.term)}
                a { class: "btn sm", href: "{expand_all}", "Expand all" }
                a { class: "btn sm", href: "{collapse_all}", "Collapse all" }
                span { class: "grow small muted",
                    if searching { "{page.matched} matching files" } else { "{page.matters.len()} matters · {total} files" }
                    if page.matched > shown { " · first {shown} shown" }
                }
            }
            div { class: "dt-head", span { "Name" } span { class: "hide-sm", "Date" } span { class: "hide-sm", "Visibility" } span { "Status" } span {} }
            div { class: "dt-body",
                for matter in page.matters.iter().filter(|m| filters.matter.is_empty() || m.code == filters.matter).filter(|m| !searching || !m.docs.is_empty()) {
                    {matter_fold(matter, filters)}
                }
                if searching && page.matched == 0 {
                    div { class: "empty", "No files match." }
                }
            }
        }
    }
}

fn matter_fold(matter: &MatterDocs, filters: &DocFilters) -> Element {
    if !matter.open {
        // A closed matter is one row; opening it loads that matter's tree.
        let open_href = filters.href(|f| f.matter.clone_from(&matter.code));
        return rsx! {
            div { class: "dt-row dt-folder dt-matter", style: "--d:0", "data-href": "{open_href}",
                span { class: "dt-name",
                    span { class: "dt-chev", {ic("right")} }
                    span { class: "dt-fi dt-bi", dangerous_inner_html: BRIEF_SVG }
                    a { href: "{open_href}", b { "{matter.name}" } }
                    span { class: "code", "{matter.code}" }
                    span { class: "dt-n", "{matter.count}" }
                }
                span { class: "dt-c hide-sm" }
                span { class: "dt-c hide-sm" }
                span { class: "dt-c" }
                a { class: "icon-btn dt-more", href: "/app/projects/{matter.code}/documents", title: "Open the matter’s Documents tab",
                    "aria-label": "Open {matter.code} documents", {ic("arrow")} }
            }
        };
    }
    let root = tree(&matter.docs);
    rsx! {
        details { class: "dt-fold", open: true,
            summary { class: "dt-row dt-folder dt-matter", style: "--d:0",
                span { class: "dt-name",
                    span { class: "dt-chev", {ic("right")} }
                    span { class: "dt-fi dt-bi", dangerous_inner_html: BRIEF_SVG }
                    b { "{matter.name}" }
                    span { class: "code", "{matter.code}" }
                    span { class: "dt-n", "{root.count()}" }
                }
                span { class: "dt-c hide-sm" }
                span { class: "dt-c hide-sm" }
                span { class: "dt-c" }
                a { class: "icon-btn dt-more", href: "/app/projects/{matter.code}/documents", title: "Open the matter’s Documents tab",
                    "aria-label": "Open {matter.code} documents", {ic("arrow")} }
            }
            {folder_rows(&root, 1, 0, filters, &no_end)}
        }
    }
}

/// A matter's Documents tab (`NAV_DOCS.render(m)`): the same tree as the Documents page for this one matter, its
/// six standard folders at the top, with search, Expand all and Upload. `end` renders each file's menu.
pub(crate) fn matter_tree(
    code: &str,
    docs: &[DocRow],
    filters: &DocFilters,
    end: FileEnd,
) -> Element {
    let root = tree(docs);
    let here = format!("/app/projects/{code}/documents");
    let term = filters.term.to_lowercase();
    rsx! {
        div { class: "card dt",
            form { class: "dt-bar", method: "get", action: "{here}", role: "search",
                {search_box(&filters.term)}
                a { class: "btn sm", href: "{here}?expand=1", "Expand all" }
                a { class: "btn sm", href: "{here}?expand=0", "Collapse all" }
                span { class: "grow small muted", "{docs.len()} files" }
                a { class: "btn sm primary", href: "#document-upload", {ic("plus")} "Upload" }
            }
            div { class: "dt-head", span { "Name" } span { class: "hide-sm", "Date" } span { class: "hide-sm", "Visibility" } span { "Status" } span {} }
            div { class: "dt-body",
                {folder_rows(&root, 0, 0, filters, end)}
                if !term.is_empty() && !docs.iter().any(|d| d.name.to_lowercase().contains(&term)) {
                    div { class: "empty", "No files match." }
                }
            }
        }
    }
}

fn listing(page: &DocumentsPage) -> Element {
    let f = &page.filters;
    let list = &page.listed;
    let (matched, shown) = (page.matched, page.listed.len());
    rsx! {
        form { class: "filters", method: "get", action: DOCUMENTS, role: "search",
            input { r#type: "hidden", name: "view", value: "{f.view}" }
            if let Some(firm) = f.firm { input { r#type: "hidden", name: "firm", value: "{firm}" } }
            input { class: "field search-in", r#type: "search", name: "term", value: "{f.term}", placeholder: "Search file names", "aria-label": "Search file names" }
            select { class: "field", name: "matter", "aria-label": "Matter", "data-auto-submit": "true",
                option { value: "", "All matters" }
                for m in page.matters.iter().filter(|m| page.active_matter_codes.contains(&m.code)) { option { value: "{m.code}", selected: f.matter == m.code, "{m.code}" } }
            }
            select { class: "field", name: "folder", "aria-label": "Folder", "data-auto-submit": "true",
                option { value: "", "All folders" }
                for t in &page.folders { option { value: "{t}", selected: &f.folder == t, "{t}" } }
            }
            select { class: "field", name: "type", "aria-label": "File type", "data-auto-submit": "true",
                option { value: "", "All file types" }
                for k in &page.kinds { option { value: "{k}", selected: &f.kind == k, "{k.to_uppercase()}" } }
            }
            select { class: "field", name: "vis", "aria-label": "Visibility", "data-auto-submit": "true",
                option { value: "", "Any visibility" }
                option { value: "client", selected: f.vis == "client", "Client can see" }
                option { value: "internal", selected: f.vis == "internal", "Internal" }
            }
            button { class: "btn sm", "Apply" }
            span { class: "grow" }
            span { class: "small muted",
                if matched == 1 { "1 file" } else { "{matched} files" }
                if matched > shown { " · newest {shown} shown" }
            }
        }
        div { class: "card table-wrap",
            table { class: "table",
                thead { tr { th { "Document" } th { "Matter" } th { class: "hide-sm", "Folder" } th { "Date" } th { class: "hide-sm", "Visibility" } } }
                tbody {
                    for doc in list {
                        tr { "data-href": "{doc.href()}",
                            td { a { class: "dt-inline", href: "{doc.href()}",
                                span { class: "ft {doc.ext}", "{doc.ext.to_uppercase().chars().take(4).collect::<String>()}" }
                                b { style: "font-weight:500", "{doc.name}" }
                            } }
                            td { span { class: "code", "{doc.matter}" } }
                            td { class: "hide-sm small muted", if doc.folder.is_empty() { "(top level)" } else { "{doc.folder}" } }
                            td { style: "white-space:nowrap", {doc.date.map_or_else(|| "—".to_string(), |d| d.format("%b %-d").to_string())} }
                            td { class: "hide-sm", span { class: if doc.client { "tag green" } else { "tag grey" }, if doc.client { "Client can see" } else { "Internal" } } }
                        }
                    }
                    if list.is_empty() { tr { td { colspan: "5", class: "empty", "No documents match." } } }
                }
            }
        }
    }
}

pub(crate) fn documents_body(page: &DocumentsPage) -> Element {
    let f = &page.filters;
    let DocStats {
        files,
        added,
        drafts,
        client,
    } = page.stats;
    let seg = |view: &str| {
        f.href(|n| {
            n.view = view.into();
            n.expand = None;
        })
    };
    let (by_matter_href, recent_href, drafts_href) = (seg("matter"), seg("recent"), seg("drafts"));
    rsx! {
        div { class: "page-head",
            div {
                h1 { "Documents" }
                p { "Every document in the firm, in the same folders as each matter’s documents folder. Each matter’s Documents tab shows just that matter." }
            }
            div { class: "actions",
                div { class: "seg",
                    a { class: if f.view == "matter" { "on" } else { "" }, href: "{by_matter_href}", "By matter" }
                    a { class: if f.view == "recent" { "on" } else { "" }, href: "{recent_href}", "Recent" }
                    a { class: if f.view == "drafts" { "on" } else { "" }, href: "{drafts_href}", "Drafts" }
                }
            }
        }
        div { class: "dt-stats",
            div { class: "card dt-stat", b { "{files}" } span { "Files" } }
            div { class: "card dt-stat", b { "{added}" } span { "Added this week" } }
            a { class: "card dt-stat", href: "{drafts_href}", b { "{drafts}" } span { "Drafts" } }
            div { class: "card dt-stat", b { "{client}" } span { "Client can see" } }
        }
        match f.view.as_str() {
            "recent" | "drafts" => listing(page),
            _ => by_matter(page),
        }
    }
}

#[component]
pub fn Documents() -> Element {
    let result = use_server_future(load_documents_page)?;
    let result = result.read();
    let Some(Ok(page)) = result.as_ref() else {
        return rsx! { main { h1 { "Documents" } p { role: "alert", "Documents could not be loaded." } } };
    };
    rsx! {
        document::Title { "Documents · Navigator" }
        crate::redesign::Shell {
            destinations: page.shell.counts.destinations(page.role, page.filters.firm, true),
            active: "Documents",
            logo: page.logo.clone(),
            person: page.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: page.shell.firms.clone(), selected: page.filters.firm, path: DOCUMENTS.into() },
            alerts: page.shell.counts.overdue(),
            {documents_body(page)}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn the_page_waits_for_its_loader_then_lists_what_it_read() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (_, lawyer) = store::test_support::seed_firm_with_new_brand(&db, "page-load").await;
            let role = crate::people::ViewerRole::Admin;
            let html =
                crate::workspace_agenda::server_harness::render_page(Documents, role, lawyer, db)
                    .await;
            assert!(html.contains("Every document in the firm"), "{html}");
        })
        .await;
    }

    fn doc(folder: &str, name: &str) -> DocRow {
        DocRow {
            id: Uuid::nil().to_string(),
            matter: "m".into(),
            name: name.into(),
            folder: folder.into(),
            ext: name
                .rsplit_once('.')
                .map(|(_, e)| e.to_string())
                .unwrap_or_default(),
            date: None,
            client: false,
        }
    }

    #[test]
    fn a_standard_project_shows_the_six_folders_in_order() {
        let root = tree(&[
            doc("Docket Filings", "a.pdf"),
            doc("Emails", "b.eml"),
            doc("onboarding", "c.pdf"),
        ]);
        let names: Vec<&str> = root.kids.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(&names[..6], &TOP);
        assert_eq!(&names[6..], &["Emails", "onboarding"]);
        assert_eq!(flag("Costs", 0), None);
    }

    /// A Project that lays out its own folders shows exactly those, with no
    /// empty standard folders and no flag on any of them.
    #[test]
    fn a_project_with_its_own_folders_shows_only_its_own() {
        let root = tree(&[
            doc("Licenses and Renewals/2027", "a.pdf"),
            doc("Costs/Receipts", "b.pdf"),
        ]);
        let names: Vec<&str> = root.kids.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(names, vec!["Costs", "Licenses and Renewals"]);
        assert_eq!(flag("Licenses and Renewals", 0), None);
        let html =
            dioxus_ssr::render_element(folder_rows(&root, 1, 0, &DocFilters::default(), &no_end));
        assert!(!html.contains("Not a standard folder"), "{html}");
        assert_eq!(
            folder_choices(
                [
                    doc("Licenses and Renewals/2027", "a.pdf"),
                    doc("Costs", "b.pdf")
                ]
                .iter()
            ),
            TOP.iter()
                .map(|top| (*top).to_string())
                .chain(["Licenses and Renewals".to_string()])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn out_of_place_folders_and_loose_files_are_flagged() {
        assert_eq!(flag("Research", 0), None);
        assert_eq!(
            flag("Work Product", 1),
            Some("Top folder nested inside another")
        );
        assert_eq!(flag("Motions (Work Product)", 1), None);
        assert_eq!(flag("mail", 1), None);
        let root = tree(&[
            doc("Work Product/Work Product/Motions", "x.docx"),
            doc("", "loose.pdf"),
        ]);
        let html =
            dioxus_ssr::render_element(folder_rows(&root, 1, 0, &DocFilters::default(), &no_end));
        assert!(html.contains("Top folder nested inside another"), "{html}");
        assert!(html.contains("Loose at the top level"), "{html}");
    }

    fn firm(matters: usize, files: usize) -> Vec<(String, String, Vec<DocRow>)> {
        (0..matters)
            .map(|m| {
                let code = format!("m{m}");
                let docs = (0..files)
                    .map(|i| DocRow {
                        matter: code.clone(),
                        ..doc("Docket Filings", &format!("filing-{i}.pdf"))
                    })
                    .collect();
                (code.clone(), code, docs)
            })
            .collect()
    }

    fn filters(view: &str) -> DocFilters {
        DocFilters {
            view: view.into(),
            ..DocFilters::default()
        }
    }

    #[test]
    fn closed_matters_carry_counts_not_files() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let (stats, _, matters, listed, _) = page_content(firm(60, 200), &filters("matter"), today);
        assert_eq!(stats.files, 12_000);
        assert!(listed.is_empty());
        assert!(matters
            .iter()
            .all(|m| !m.open && m.docs.is_empty() && m.count == 200));

        let one = DocFilters {
            matter: "m7".into(),
            ..filters("matter")
        };
        let (_, _, matters, _, _) = page_content(firm(60, 200), &one, today);
        let open: Vec<_> = matters.iter().filter(|m| m.open).collect();
        assert_eq!(open.len(), 1);
        assert_eq!((open[0].code.as_str(), open[0].docs.len()), ("m7", 200));
    }

    #[test]
    fn a_search_and_the_recent_view_render_a_bounded_slice() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let search = DocFilters {
            term: "FILING".into(),
            ..filters("matter")
        };
        let (_, _, matters, _, matched) = page_content(firm(60, 200), &search, today);
        assert_eq!(matched, 12_000);
        assert_eq!(
            matters.iter().map(|m| m.docs.len()).sum::<usize>(),
            SEARCHED
        );

        let (_, kinds, _, listed, matched) = page_content(firm(60, 200), &filters("recent"), today);
        assert_eq!((matched, listed.len()), (12_000, LISTED));
        assert_eq!(kinds, vec!["pdf".to_string()]);
    }

    #[test]
    fn a_word_document_in_work_product_is_a_draft() {
        assert!(doc("Work Product/Motions (Work Product)", "draft.docx").is_draft());
        assert!(!doc("Docket Filings", "order.docx").is_draft());
        assert!(!doc("Work Product", "notes.md").is_draft());
    }

    #[test]
    fn a_path_splits_into_folder_and_name() {
        assert_eq!(
            split_path("Work Product/Motions (Work Product)/2026.12.01_draft.docx"),
            (
                "Work Product/Motions (Work Product)".into(),
                "2026.12.01_draft.docx".into()
            )
        );
        assert_eq!(split_path("loose.pdf"), (String::new(), "loose.pdf".into()));
    }

    fn row(
        matter: &str,
        folder: &str,
        name: &str,
        date: Option<(i32, u32, u32)>,
        client: bool,
    ) -> DocRow {
        DocRow {
            matter: matter.into(),
            date: date.and_then(|(y, m, d)| NaiveDate::from_ymd_opt(y, m, d)),
            client,
            ..doc(folder, name)
        }
    }

    #[test]
    fn a_closed_matter_is_one_row_that_opens_its_tree() {
        let html =
            dioxus_ssr::render_element(documents_body(&page("matter", DocFilters::default())));
        assert!(
            html.contains("Open sample-divorce documents")
                && html.contains(r#"href="/app/projects/sample-divorce/documents""#),
            "{html}"
        );
        assert!(!html.contains("letter.txt"), "{html}");
    }

    fn page(view: &str, filters: DocFilters) -> DocumentsPage {
        page_with(fixture(), view, filters)
    }

    fn fixture() -> Vec<(String, String, Vec<DocRow>)> {
        vec![
            (
                "sample-estate".to_owned(),
                "Estate of Bigfoot".to_owned(),
                vec![
                    row(
                        "sample-estate",
                        "Work Product",
                        "will-draft.docx",
                        Some((2026, 12, 6)),
                        false,
                    ),
                    row(
                        "sample-estate",
                        "Engagement",
                        "engagement.pdf",
                        Some((2026, 11, 1)),
                        true,
                    ),
                    row(
                        "sample-estate",
                        "Docket Filings/pleadings",
                        "petition.pdf",
                        None,
                        true,
                    ),
                ],
            ),
            (
                "sample-divorce".to_owned(),
                "Tansy v. Tansy".to_owned(),
                vec![row(
                    "sample-divorce",
                    "Correspondence (Served)",
                    "letter.txt",
                    Some((2026, 12, 7)),
                    false,
                )],
            ),
        ]
    }

    fn page_with(
        all: Vec<(String, String, Vec<DocRow>)>,
        view: &str,
        filters: DocFilters,
    ) -> DocumentsPage {
        let filters = DocFilters {
            view: view.into(),
            ..filters
        };
        let (stats, kinds, matters, listed, matched) =
            page_content(all, &filters, NaiveDate::from_ymd_opt(2026, 12, 8).unwrap());
        DocumentsPage {
            shell: crate::inbox::InboxShell::default(),
            role: crate::people::ViewerRole::Lawyer,
            logo: None,
            filters,
            stats,
            kinds,
            folders: TOP.iter().map(|top| (*top).to_string()).collect(),
            active_matter_codes: matters.iter().map(|matter| matter.code.clone()).collect(),
            matters,
            listed,
            matched,
        }
    }

    /// The counts sit above every view: files, added this week, drafts and what the client sees.
    #[test]
    fn the_page_counts_files_and_folds_each_matter_into_its_folders() {
        let firm = Uuid::from_u128(7);
        let html = dioxus_ssr::render_element(documents_body(&page(
            "matter",
            DocFilters {
                matter: "sample-estate".into(),
                folder: "Docket Filings/pleadings".into(),
                firm: Some(firm),
                ..DocFilters::default()
            },
        )));
        for expected in [
            "<b>4</b><span>Files</span>",
            "<b>2</b><span>Added this week</span>",
            "<b>1</b><span>Drafts</span>",
            "<b>2</b><span>Client can see</span>",
            "2 matters · 4 files",
            "Estate of Bigfoot",
            "Open sample-estate documents",
            "Client can see",
            "Internal",
            "Empty",
            "Expand all",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        assert!(
            html.contains(&format!("firm={firm}")),
            "the Firm rides every link: {html}"
        );
        assert!(html.contains("expand=1"), "{html}");
        // The folder named in the link opens down to it.
        let pleadings = html.find("<b>pleadings</b>").unwrap();
        let fold = html[..pleadings].rfind("<details").unwrap();
        assert!(html[fold..pleadings].contains("open"), "{html}");
    }

    #[test]
    fn a_search_that_matches_nothing_says_so() {
        let html = dioxus_ssr::render_element(documents_body(&page(
            "matter",
            DocFilters {
                term: "nothing like it".into(),
                ..DocFilters::default()
            },
        )));
        assert!(html.contains("No files match."), "{html}");
        let html = dioxus_ssr::render_element(documents_body(&page(
            "matter",
            DocFilters {
                term: "PETITION".into(),
                matter: "sample-estate".into(),
                ..DocFilters::default()
            },
        )));
        assert!(
            html.contains("petition.pdf") && !html.contains("letter.txt"),
            "{html}"
        );
        assert!(!html.contains("No files match."), "{html}");
    }

    #[test]
    fn recent_lists_the_newest_first_through_every_filter() {
        let html =
            dioxus_ssr::render_element(documents_body(&page("recent", DocFilters::default())));
        assert!(html.contains("4 files"), "{html}");
        let letter = html.find("letter.txt").unwrap();
        let will = html.find("will-draft.docx").unwrap();
        let petition = html.find("petition.pdf").unwrap();
        assert!(
            letter < will && will < petition,
            "newest first, undated last: {html}"
        );
        assert!(
            html.contains("(top level)") || html.contains("Docket Filings/pleadings"),
            "{html}"
        );
        assert!(html.contains(">PDF</option>"), "{html}");

        let one = dioxus_ssr::render_element(documents_body(&page(
            "recent",
            DocFilters {
                matter: "sample-estate".into(),
                folder: "Docket Filings".into(),
                kind: "pdf".into(),
                vis: "client".into(),
                term: "peti".into(),
                firm: Some(Uuid::nil()),
                ..DocFilters::default()
            },
        )));
        assert!(
            one.contains("1 file") && one.contains("petition.pdf"),
            "{one}"
        );
        assert!(!one.contains("engagement.pdf"), "{one}");

        let none = dioxus_ssr::render_element(documents_body(&page(
            "recent",
            DocFilters {
                vis: "internal".into(),
                kind: "pdf".into(),
                ..DocFilters::default()
            },
        )));
        assert!(none.contains("No documents match."), "{none}");
    }

    #[test]
    fn drafts_are_the_word_documents_in_work_product_and_a_long_list_is_cut() {
        let html =
            dioxus_ssr::render_element(documents_body(&page("drafts", DocFilters::default())));
        assert!(
            html.contains("will-draft.docx") && !html.contains("engagement.pdf"),
            "{html}"
        );

        let mut all = fixture();
        all[0].2 = (0..61)
            .map(|n| {
                row(
                    "sample-estate",
                    "Costs",
                    &format!("receipt-{n:02}.pdf"),
                    Some((2026, 1, 1)),
                    false,
                )
            })
            .collect();
        let long = page_with(all, "recent", DocFilters::default());
        let html = dioxus_ssr::render_element(documents_body(&long));
        assert!(
            html.contains("62 files") && html.contains("newest 60 shown"),
            "{html}"
        );
    }

    #[test]
    fn a_matter_tab_shows_its_own_tree_with_upload_and_search() {
        let docs = fixture().swap_remove(0).2;
        let end = |d: &DocRow| rsx! { span { "Menu for {d.name}" } };
        let html = dioxus_ssr::render_element(matter_tree(
            "sample-estate",
            &docs,
            &DocFilters {
                expand: Some(true),
                ..DocFilters::default()
            },
            &end,
        ));
        assert!(
            html.contains("3 files") && html.contains("#document-upload"),
            "{html}"
        );
        assert!(html.contains("Menu for petition.pdf"), "{html}");
        assert!(
            html.contains(r#"href="/app/projects/sample-estate/documents?expand=0""#),
            "{html}"
        );
        let html = dioxus_ssr::render_element(matter_tree(
            "sample-estate",
            &docs,
            &DocFilters {
                term: "zzz".into(),
                ..DocFilters::default()
            },
            &end,
        ));
        assert!(html.contains("No files match."), "{html}");
    }

    #[test]
    fn a_filter_link_encodes_each_value_it_keeps() {
        let filters = DocFilters {
            view: "recent".into(),
            term: "a b".into(),
            folder: "Work Product".into(),
            kind: "pdf".into(),
            vis: "client".into(),
            matter: "m".into(),
            expand: Some(false),
            firm: Some(Uuid::nil()),
        };
        let href = filters.href(|_| {});
        assert!(href.starts_with("/app/documents?view=recent&term=a%20b&matter=m&folder=Work%20Product&type=pdf&vis=client&expand=0&firm="), "{href}");
    }

    /// The page reads each open matter the lawyer is on, its documents at their current revisions.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn the_page_loads_the_lawyers_open_matters_and_their_documents() {
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "documents-page").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Documented matter").await;
            store::projects::designate_dri(&db, matter.id, lawyer, store::projects::DriSide::Lawyer)
                .await
                .unwrap();
            store::test_support::seed_signed_onboarding(&db, matter.id, lawyer).await;
            for (name, kind, visibility, published) in [
                ("order.pdf", "court_order", "client", Some("2026-12-01T10:00:00Z")),
                ("notes.docx", "memo", "internal", None),
            ] {
                sqlx::query(
                    "INSERT INTO asset (id,storage_key,content_type,byte_size,sha256_hex,visibility,project_id,filename,kind,published_at) \
                     VALUES ($1,$2,'application/octet-stream',1,$3,$4,$5,$6,$7,$8)",
                )
                .bind(Uuid::now_v7())
                .bind(format!("blobs/{name}"))
                .bind(format!("{:064}", name.len()))
                .bind(visibility)
                .bind(matter.id)
                .bind(name)
                .bind(kind)
                .bind(published)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            let page = crate::workspace_agenda::server_harness::serve(
                crate::people::ViewerRole::Admin,
                Some(lawyer),
                "view=recent&term=%20ord%20&type=pdf&vis=client&expand=1",
                db.clone(),
                load_documents_page_data(),
            )
            .await
            .unwrap();
            assert_eq!(page.filters.view, "recent");
            assert_eq!(page.filters.term, "ord");
            assert_eq!(page.filters.expand, Some(true));
            assert_eq!(page.matters.len(), 1);
            assert_eq!(page.matters[0].count, 2);
            assert_eq!(page.matched, 1);
            let order = page.listed.iter().find(|d| d.name == "order.pdf").unwrap();
            assert!(order.client && order.ext == "pdf");
            assert_eq!(order.date, NaiveDate::from_ymd_opt(2026, 12, 1));

            // Matters read by name, and an unknown view falls back to the list by matter.
            let earlier = seed_project_on_firm(&db, Some(firm), "A first matter").await;
            store::projects::designate_dri(&db, earlier.id, lawyer, store::projects::DriSide::Lawyer)
                .await
                .unwrap();
            for (query, view) in [("view=drafts", "drafts"), ("view=other", "matter")] {
                let page = crate::workspace_agenda::server_harness::serve(
                    crate::people::ViewerRole::Admin,
                    Some(lawyer),
                    query,
                    db.clone(),
                    load_documents_page_data(),
                )
                .await
                .unwrap();
                assert_eq!(page.filters.view, view);
                let names: Vec<_> = page.matters.iter().map(|m| m.name.as_str()).collect();
                assert_eq!(names, ["A first matter", "Documented matter"]);
                assert_eq!(page.active_matter_codes.as_slice(), std::slice::from_ref(&matter.code));
            }
            store::test_support::hide_table(&pg, "onboarding_signature_evidence").await;
            let unavailable = crate::workspace_agenda::server_harness::serve(
                crate::people::ViewerRole::Admin,
                Some(lawyer),
                "",
                db,
                load_documents_page_data(),
            )
            .await;
            assert!(unavailable.is_err());
            store::test_support::restore_table(&pg, "onboarding_signature_evidence").await;
        })
        .await;
    }
}
