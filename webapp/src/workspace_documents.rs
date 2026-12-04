//! The firm's Documents page in the prototype's layout (`guieb-shook/navigator/v1/docs.js`, `hub` and `render`).
//!
//! - **By matter:** every matter as a folder, with its folders, subfolders and files beneath, each folder folding
//!   open like Finder, with Expand all, Collapse all and search. The five standard folders always show. A folder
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

/// The five standard top folders, in the order the tree shows them.
pub(crate) const TOP: [&str; 5] = [
    "Client Production",
    "Correspondence (Served)",
    "Docket Filings",
    "Engagement",
    "Work Product",
];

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

/// A matter's tree: the five standard folders always, then every folder that holds a document.
pub(crate) fn tree(docs: &[DocRow]) -> Folder {
    let mut root = Folder::default();
    for top in TOP {
        root.node(top);
    }
    for doc in docs {
        root.node(&doc.folder).files.push(doc.clone());
    }
    root.sort();
    root
}

/// A folder outside the firm's structure. `depth` is the folder's depth within the matter, 0 for a top folder.
pub(crate) fn flag(name: &str, depth: usize) -> Option<&'static str> {
    if depth == 0 && !TOP.contains(&name) {
        Some("Not a standard folder")
    } else if depth > 0 && TOP.contains(&name) {
        Some("Top folder nested inside another")
    } else {
        None
    }
}

/// One matter's section of the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MatterDocs {
    code: String,
    name: String,
    docs: Vec<DocRow>,
}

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

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The firm's Documents page.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentsPage {
    shell: crate::inbox::InboxShell,
    role: crate::people::ViewerRole,
    logo: Option<crate::components::AppLogo>,
    today: NaiveDate,
    filters: DocFilters,
    matters: Vec<MatterDocs>,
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
    let mut matters = Vec::new();
    for project in projects {
        matters.push(MatterDocs {
            code: project.code.clone(),
            name: project.name.clone(),
            docs: matter_docs(&db, project.id, &project.code).await?,
        });
    }
    Ok(DocumentsPage {
        shell: crate::inbox::inbox_shell(scope.role).await,
        role: scope.role,
        logo: crate::app_chrome::app_logo_from_context().await,
        today: chrono::Utc::now().date_naive(),
        filters: DocFilters {
            view: view.into(),
            term: query.term.unwrap_or_default().trim().to_string(),
            matter: query.matter.or(query.project).unwrap_or_default(),
            folder: query.folder.unwrap_or_default(),
            kind: query.kind.unwrap_or_default(),
            vis: query.vis.unwrap_or_default(),
            expand: query.expand.as_deref().map(|e| e == "1"),
            firm: scope.firm,
        },
        matters,
    })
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
    let term = filters.term.to_lowercase();
    let total: usize = page.matters.iter().map(|m| m.docs.len()).sum();
    let expand_all = filters.href(|f| f.expand = Some(true));
    let collapse_all = filters.href(|f| {
        f.expand = Some(false);
        f.term.clear();
    });
    rsx! {
        div { class: "card dt",
            form { class: "dt-bar", method: "get", action: DOCUMENTS, role: "search",
                input { r#type: "hidden", name: "view", value: "matter" }
                if let Some(firm) = filters.firm { input { r#type: "hidden", name: "firm", value: "{firm}" } }
                {search_box(&filters.term)}
                a { class: "btn sm", href: "{expand_all}", "Expand all" }
                a { class: "btn sm", href: "{collapse_all}", "Collapse all" }
                span { class: "grow small muted", "{page.matters.len()} matters · {total} files" }
            }
            div { class: "dt-head", span { "Name" } span { class: "hide-sm", "Date" } span { class: "hide-sm", "Visibility" } span { "Status" } span {} }
            div { class: "dt-body",
                for matter in page.matters.iter().filter(|m| filters.matter.is_empty() || m.code == filters.matter).filter(|m| term.is_empty() || m.docs.iter().any(|d| d.name.to_lowercase().contains(&term))) {
                    {matter_fold(matter, filters)}
                }
                if !term.is_empty() && !page.matters.iter().any(|m| m.docs.iter().any(|d| d.name.to_lowercase().contains(&term))) {
                    div { class: "empty", "No files match." }
                }
            }
        }
    }
}

fn matter_fold(matter: &MatterDocs, filters: &DocFilters) -> Element {
    let root = tree(&matter.docs);
    let open =
        !filters.term.is_empty() || filters.expand == Some(true) || filters.matter == matter.code;
    rsx! {
        details { class: "dt-fold", open,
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
/// five standard folders at the top, with search, Expand all and Upload. `end` renders each file's menu.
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

fn listing(page: &DocumentsPage, drafts: bool) -> Element {
    let f = &page.filters;
    let term = f.term.to_lowercase();
    let mut list: Vec<&DocRow> = page
        .matters
        .iter()
        .flat_map(|m| m.docs.iter())
        .filter(|d| !drafts || d.is_draft())
        .filter(|d| f.matter.is_empty() || d.matter == f.matter)
        .filter(|d| f.folder.is_empty() || d.folder.split('/').next() == Some(f.folder.as_str()))
        .filter(|d| f.kind.is_empty() || d.ext == f.kind)
        .filter(|d| f.vis.is_empty() || (f.vis == "client") == d.client)
        .filter(|d| term.is_empty() || d.name.to_lowercase().contains(&term))
        .collect();
    list.sort_by(|a, b| (b.date, &a.name).cmp(&(a.date, &b.name)));
    let shown = list.len().min(60);
    let mut kinds: Vec<&str> = page
        .matters
        .iter()
        .flat_map(|m| m.docs.iter().map(|d| d.ext.as_str()))
        .filter(|e| !e.is_empty())
        .collect();
    kinds.sort_unstable();
    kinds.dedup();
    rsx! {
        form { class: "filters", method: "get", action: DOCUMENTS, role: "search",
            input { r#type: "hidden", name: "view", value: "{f.view}" }
            if let Some(firm) = f.firm { input { r#type: "hidden", name: "firm", value: "{firm}" } }
            input { class: "field search-in", r#type: "search", name: "term", value: "{f.term}", placeholder: "Search file names", "aria-label": "Search file names" }
            select { class: "field", name: "matter", "aria-label": "Matter", "data-auto-submit": "true",
                option { value: "", "All matters" }
                for m in &page.matters { option { value: "{m.code}", selected: f.matter == m.code, "{m.code}" } }
            }
            select { class: "field", name: "folder", "aria-label": "Folder", "data-auto-submit": "true",
                option { value: "", "All folders" }
                for t in TOP { option { value: "{t}", selected: f.folder == t, "{t}" } }
            }
            select { class: "field", name: "type", "aria-label": "File type", "data-auto-submit": "true",
                option { value: "", "All file types" }
                for k in kinds { option { value: "{k}", selected: f.kind == k, "{k.to_uppercase()}" } }
            }
            select { class: "field", name: "vis", "aria-label": "Visibility", "data-auto-submit": "true",
                option { value: "", "Any visibility" }
                option { value: "client", selected: f.vis == "client", "Client can see" }
                option { value: "internal", selected: f.vis == "internal", "Internal" }
            }
            button { class: "btn sm", "Apply" }
            span { class: "grow" }
            span { class: "small muted",
                if list.len() == 1 { "1 file" } else { "{list.len()} files" }
                if list.len() > shown { " · newest {shown} shown" }
            }
        }
        div { class: "card table-wrap",
            table { class: "table",
                thead { tr { th { "Document" } th { "Matter" } th { class: "hide-sm", "Folder" } th { "Date" } th { class: "hide-sm", "Visibility" } } }
                tbody {
                    for doc in list.iter().take(shown) {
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
    let all: Vec<&DocRow> = page.matters.iter().flat_map(|m| m.docs.iter()).collect();
    let week_ago = page.today - chrono::Days::new(7);
    let added = all
        .iter()
        .filter(|d| d.date.is_some_and(|x| x >= week_ago))
        .count();
    let drafts = all.iter().filter(|d| d.is_draft()).count();
    let client = all.iter().filter(|d| d.client).count();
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
            div { class: "card dt-stat", b { "{all.len()}" } span { "Files" } }
            div { class: "card dt-stat", b { "{added}" } span { "Added this week" } }
            a { class: "card dt-stat", href: "{drafts_href}", b { "{drafts}" } span { "Drafts" } }
            div { class: "card dt-stat", b { "{client}" } span { "Client can see" } }
        }
        match f.view.as_str() {
            "recent" => listing(page, false),
            "drafts" => listing(page, true),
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
    fn the_five_standard_folders_always_show_and_lead_in_order() {
        let root = tree(&[doc("Research", "a.pdf")]);
        let names: Vec<&str> = root.kids.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(&names[..5], &TOP);
        assert_eq!(names[5], "Research");
    }

    #[test]
    fn out_of_place_folders_and_loose_files_are_flagged() {
        assert_eq!(flag("Research", 0), Some("Not a standard folder"));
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
}
