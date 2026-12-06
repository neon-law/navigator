//! A matter's Documents tab: the Documents page's folder tree for this one matter
//! (the six standard folders first), each file with a menu holding Download, its
//! earlier versions, its Service and Move, plus the rows and server-side helpers
//! it renders from
//! ([`crate::lawyer_project_detail`] composes the page around it).

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::lawyer_project_detail::LawyerDetailView;
use crate::workspace_documents::{matter_tree, DocFilters, DocRow};

/// One revision in a grouped lawyer document history.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct LawyerDocRevision {
    pub id: String,
    pub filename: String,
    /// This revision's own stored visibility, as the plain word rendered on
    /// the page (`"internal"` or `"shared"`) — never an icon or a colour
    /// alone. A chain's revisions may disagree (an internal draft beside a
    /// shared executed copy under one slug); that is normal, so each
    /// revision carries its own value rather than inheriting the row's.
    pub visibility: String,
    /// When this revision was filed, as the page prints it
    /// (`5 Nov 26 14:00 UTC`).
    #[serde(default)]
    pub created_at: String,
}

/// One document row (the operative filename + id and its revision history).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct LawyerDocRow {
    pub id: String,
    pub filename: String,
    /// The operative revision's visibility, as the plain word rendered in
    /// the table's Visibility column. See [`LawyerDocRevision::visibility`].
    pub visibility: String,
    /// The document's path below a Project checkout's `documents/`
    /// (`Docket Filings/pleadings/motion.pdf`), by the layout `navigator
    /// project sync` writes.
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub move_from: Option<String>,
    /// Newest-first revisions for a slugged document. Empty for one-off assets.
    pub revisions: Vec<LawyerDocRevision>,
    /// The Service recorded on any revision of this document, one
    /// display-ready line each, earliest served first.
    #[serde(default)]
    pub service: Vec<String>,
    /// When it was published, else received.
    #[serde(default)]
    pub date: Option<chrono::NaiveDate>,
    /// A receipt in Costs that no expense names yet: its menu offers "Record expense".
    #[serde(default)]
    pub record_expense: bool,
}

/// Each document revision's Service, as the row prints it: the method, the
/// date, the recipient and the party they appear for, and the docket entry
/// it appears on.
#[cfg(feature = "server")]
pub(crate) async fn service_lines(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
) -> Result<std::collections::HashMap<uuid::Uuid, Vec<String>>, String> {
    let rows = store::project_service::list(application_store, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let mut entries: std::collections::HashMap<uuid::Uuid, String> =
        std::collections::HashMap::new();
    if !rows.is_empty() {
        for entry in store::cases::docket_for_project(application_store, project_id)
            .await
            .map_err(|error| error.to_string())?
        {
            if let Some(document) = entry.document_asset_id {
                entries
                    .entry(document)
                    .or_insert_with(|| entry.court_reference());
            }
        }
    }
    let mut lines: std::collections::HashMap<uuid::Uuid, Vec<String>> =
        std::collections::HashMap::new();
    for row in rows {
        let method = store::project_service::ServiceMethod::parse(&row.method)
            .map_or(row.method.clone(), |method| {
                method.certificate_phrase().to_string()
            });
        let counsel = row
            .counsel_for
            .as_deref()
            .map(|party| format!(", counsel for {party}"))
            .unwrap_or_default();
        let reference = entries
            .get(&row.document_id)
            .map(|entry| format!(" ({entry})"))
            .unwrap_or_default();
        lines.entry(row.document_id).or_default().push(format!(
            "Served {method} on {} on {}{counsel}{reference}",
            row.served_on, row.recipient
        ));
    }
    Ok(lines)
}

/// `"shared"` for `store::documents::visibility::CLIENT`; `"internal"` for
/// anything else, which is both the stored default and the safe reading of an
/// unrecognized value.
#[cfg(feature = "server")]
pub(crate) fn visibility_word(stored: &str) -> String {
    if stored == store::documents::visibility::CLIENT {
        "shared".to_string()
    } else {
        "internal".to_string()
    }
}

/// The upload form's limits and the copy that states them, computed
/// server-side from `store::documents` so the wasm client never needs the
/// `store` crate and the form can never state a limit the server does not
/// enforce.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UploadFormLimits {
    /// Most files one submission may carry.
    pub max_files: usize,
    /// Most bytes one submission may carry across every file.
    pub max_bytes: u64,
    /// The help line under the file picker.
    pub help: String,
    /// The refusal shown when a selection is over a limit.
    pub refusal: String,
}

/// The upload form's limits from the constants the upload handler enforces.
#[cfg(feature = "server")]
pub(crate) fn upload_form_limits() -> UploadFormLimits {
    use store::documents::{
        human_bytes, upload_form_limit_message, MAX_UPLOAD_FORM_BYTES, MAX_UPLOAD_FORM_FILES,
    };
    UploadFormLimits {
        max_files: MAX_UPLOAD_FORM_FILES,
        max_bytes: MAX_UPLOAD_FORM_BYTES as u64,
        help: format!(
            "Select one file or several — each is filed as its own document. One upload carries at \
             most {MAX_UPLOAD_FORM_FILES} files and {} in total.",
            human_bytes(MAX_UPLOAD_FORM_BYTES)
        ),
        refusal: upload_form_limit_message(),
    }
}

/// The document-upload Kind select's options, as `(value, label)` — every
/// `Kind` valid in the asset lane, in [`rules::kind::Kind::ALL`] order. Computed
/// here rather than duplicated as literal strings, so a new asset-lane kind
/// reaches the upload form for free.
#[cfg(feature = "server")]
pub(crate) fn asset_kind_choices() -> Vec<(String, String)> {
    rules::kind::Kind::ALL
        .iter()
        .filter(|k| k.valid_for(rules::kind::Lane::Asset))
        .map(|k| {
            (
                k.as_str().to_string(),
                format!("{} ({})", k.describe(), k.as_str()),
            )
        })
        .collect()
}

/// Browse the current folder and each file's revision history.
pub(crate) fn documents_table(view: &LawyerDetailView) -> Element {
    let docs: Vec<DocRow> = view
        .documents
        .iter()
        .map(|doc| {
            let path = if doc.path.is_empty() {
                doc.filename.as_str()
            } else {
                doc.path.as_str()
            };
            let (folder, name) = crate::workspace_documents::split_path(path);
            DocRow {
                id: doc.id.clone(),
                matter: view.code.clone(),
                ext: name
                    .rsplit_once('.')
                    .map(|(_, e)| e.to_lowercase())
                    .unwrap_or_default(),
                name,
                folder,
                date: doc.date,
                client: doc.visibility == "shared",
            }
        })
        .collect();
    let filters = DocFilters {
        term: view.document_term.clone(),
        folder: view.document_folder.clone(),
        expand: view.document_expand,
        ..DocFilters::default()
    };
    let end = |row: &DocRow| match view.documents.iter().find(|doc| doc.id == row.id) {
        Some(doc) => file_menu(view, doc, &row.name),
        None => rsx! { span {} },
    };
    rsx! {
        if view.documents.is_empty() {
            p { class: "projects-empty", "No documents yet." }
        }
        {matter_tree(&view.code, &docs, &filters, &end)}
    }
}

/// A file's menu on the tab: Download, its earlier versions, the Service recorded on it, and Move.
fn file_menu(view: &LawyerDetailView, doc: &LawyerDocRow, name: &str) -> Element {
    let base = format!("/app/projects/{}/documents", view.code);
    rsx! {
        details { class: "row-menu",
            summary { class: "icon-btn dt-more", "aria-label": "More for {name}", "\u{22ef}" }
            div { class: "row-menu__body",
                a { class: "nav-link", href: "{base}/{doc.id}/download", "Download" }
                if doc.record_expense {
                    a { class: "nav-link", href: "/app/projects/{view.code}/finances?receipt={doc.id}", "Record expense" }
                }
                span { class: "small muted",
                    "{access_label(&doc.visibility)} · "
                    if doc.revisions.len() == 1 { "1 revision" } else if doc.revisions.is_empty() { "No revisions" } else { "{doc.revisions.len()} revisions" }
                }
                if doc.revisions.len() > 1 {
                    table { class: "nav-table",
                        caption { "Previous versions" }
                        thead {
                            tr {
                                th { scope: "col", "Filename" }
                                th { scope: "col", "Created at" }
                                th { scope: "col", "Client access" }
                            }
                        }
                        tbody {
                            // The first revision is the operative one the row already shows.
                            for revision in doc.revisions.iter().skip(1) {
                                tr {
                                    td { a { class: "nav-link", href: "{base}/{revision.id}/download", "{revision.filename}" } }
                                    td { "{revision.created_at}" }
                                    td { {access_label(&revision.visibility)} }
                                }
                            }
                        }
                    }
                }
                if !doc.service.is_empty() {
                    ul { class: "project-documents__service",
                        for line in doc.service.iter() {
                            li { "{line}" }
                        }
                    }
                }
                {move_form(view, doc, name)}
            }
        }
    }
}

fn move_form(view: &LawyerDetailView, doc: &LawyerDocRow, name: &str) -> Element {
    let Some(current) = &doc.move_from else {
        return rsx! {};
    };
    rsx! {
        details {
            summary { "Move {name}" }
            p { "This proposes a folder change in the matter’s repository." }
            form { method: "post", action: "/app/projects/{view.code}/documents/{doc.id}/move",
                input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                input { r#type: "hidden", name: "from", value: "{current}" }
                label { r#for: "folder-{doc.id}", "Destination folder for {name}" }
                select { class: "nav-select", id: "folder-{doc.id}", name: "folder", required: true,
                    option { value: "", "Choose a folder" }
                    for destination in view.document_move_folders.iter().filter(|f| *f != current) {
                        option { value: "{destination}", "{destination}" }
                    }
                }
                button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Propose move" }
            }
        }
    }
}

fn access_label(visibility: &str) -> &'static str {
    if visibility == "shared" {
        "Shared with client"
    } else {
        "Internal"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lawyer_project_detail::LawyerDetailView;

    fn view_with_documents(documents: Vec<LawyerDocRow>) -> LawyerDetailView {
        LawyerDetailView {
            code: "sample-litigation".to_string(),
            documents,
            ..LawyerDetailView::default()
        }
    }

    fn render_documents(documents: Vec<LawyerDocRow>) -> String {
        dioxus_ssr::render_element(documents_table(&view_with_documents(documents)))
    }

    #[test]
    fn moving_a_document_posts_its_current_folder_and_an_accessibly_labeled_destination() {
        let mut view = view_with_documents(vec![LawyerDocRow {
            record_expense: false,
            id: "doc".into(),
            filename: "memo.pdf".into(),
            path: "Work Product/memo.pdf".into(),
            move_from: Some("Work Product".into()),
            visibility: "internal".into(),
            revisions: vec![],
            service: vec![],
            date: None,
        }]);
        view.document_folder = "Work Product".into();
        view.document_move_folders = vec!["Work Product".into(), "Engagement".into()];
        let html = dioxus_ssr::render_element(documents_table(&view));
        for expected in [
            "Move memo.pdf",
            "action=\"/app/projects/sample-litigation/documents/doc/move\"",
            "name=\"from\" value=\"Work Product\"",
            "for=\"folder-doc\"",
            "Destination folder for memo.pdf",
            "id=\"folder-doc\"",
            "value=\"Engagement\"",
            "Propose move",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        view.documents[0].move_from = None;
        assert!(!dioxus_ssr::render_element(documents_table(&view)).contains("Propose move"));
    }

    #[test]
    fn a_receipt_in_costs_offers_record_expense() {
        let row = |record_expense| LawyerDocRow {
            record_expense,
            id: "rcpt".into(),
            filename: "2026.11.20_regal.pdf".into(),
            path: "Costs/2026.11.20_regal.pdf".into(),
            move_from: None,
            visibility: "internal".into(),
            revisions: vec![],
            service: vec![],
            date: None,
        };
        let html = render_documents(vec![row(true)]);
        assert!(
            html.contains("href=\"/app/projects/sample-litigation/finances?receipt=rcpt\""),
            "{html}"
        );
        assert!(html.contains("Record expense"));
        assert!(!render_documents(vec![row(false)]).contains("Record expense"));
    }

    #[test]
    fn an_empty_document_table_shows_the_empty_state() {
        let html = dioxus_ssr::render_element(documents_table(&LawyerDetailView::default()));
        assert!(html.contains("No documents yet."), "{html}");
    }

    #[test]
    fn a_document_with_an_internal_operative_revision_reads_as_internal() {
        let html = render_documents(vec![LawyerDocRow {
            record_expense: false,
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
            filename: "memo.pdf".to_string(),
            visibility: "internal".to_string(),
            move_from: None,
            path: String::new(),
            revisions: Vec::new(),
            service: Vec::new(),
            date: None,
        }]);
        assert!(
            html.contains("Internal · ") && html.contains(">Internal</span>"),
            "{html}"
        );
    }

    #[test]
    fn a_document_with_a_client_visible_operative_revision_reads_as_shared() {
        let html = render_documents(vec![LawyerDocRow {
            record_expense: false,
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
            filename: "retainer.pdf".to_string(),
            visibility: "shared".to_string(),
            move_from: None,
            path: String::new(),
            revisions: Vec::new(),
            service: Vec::new(),
            date: None,
        }]);
        assert!(
            html.contains("Shared with client · ") && html.contains("Client can see"),
            "{html}"
        );
    }

    /// LAW-124: a document's Service lines print beside its visibility,
    /// one per record, and a document with none prints no list.
    #[test]
    fn a_served_document_lists_each_service_beside_its_visibility() {
        let html = render_documents(vec![LawyerDocRow {
            record_expense: false,
            id: "a".into(),
            filename: "motion.pdf".into(),
            visibility: "internal".into(),
            move_from: None,
            path: String::new(),
            revisions: Vec::new(),
            service: vec![
                "Served by mail on 2026-03-05 on Example Counsel, counsel for Defendant (D.I. 12)"
                    .into(),
                "Served by electronic service on 2026-03-06 on Other Counsel (D.I. 12)".into(),
            ],
            date: None,
        }]);
        assert_eq!(html.matches("<li>Served ").count(), 2, "{html}");
        assert!(html.contains("project-documents__service"), "{html}");
        assert!(html.contains("counsel for Defendant (D.I. 12)"), "{html}");
        let none = render_documents(vec![LawyerDocRow {
            record_expense: false,
            id: "b".into(),
            filename: "letter.pdf".into(),
            visibility: "internal".into(),
            move_from: None,
            path: String::new(),
            revisions: Vec::new(),
            service: Vec::new(),
            date: None,
        }]);
        assert!(!none.contains("project-documents__service"), "{none}");
    }

    #[test]
    fn a_slugless_one_off_asset_still_shows_the_visibility_column() {
        // Empty `revisions` is exactly the one-off-asset shape (#511's
        // `NULL`-slug rows never enter a chain), and the column still renders.
        let html = render_documents(vec![LawyerDocRow {
            record_expense: false,
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
            filename: "inbound-attachment.pdf".to_string(),
            visibility: "internal".to_string(),
            move_from: None,
            path: String::new(),
            revisions: Vec::new(),
            service: Vec::new(),
            date: None,
        }]);
        assert!(html.contains("Internal · No revisions"), "{html}");
    }

    #[test]
    fn a_chain_whose_revisions_disagree_shows_the_operative_value_and_each_revisions_own() {
        let html = render_documents(vec![LawyerDocRow {
            record_expense: false,
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
            filename: "agreement.pdf".to_string(),
            // The operative (newest) revision is shared…
            visibility: "shared".to_string(),
            move_from: None,
            path: String::new(),
            revisions: vec![
                LawyerDocRevision {
                    id: "00000000-0000-0000-0000-0000000000aa".to_string(),
                    filename: "agreement.pdf".to_string(),
                    visibility: "shared".to_string(),
                    created_at: "2 Nov 26 09:00 UTC".to_string(),
                },
                // …while an earlier draft under the same slug stayed internal.
                LawyerDocRevision {
                    id: "00000000-0000-0000-0000-0000000000ac".to_string(),
                    filename: "agreement.pdf".to_string(),
                    visibility: "internal".to_string(),
                    created_at: "1 Nov 26 14:30 UTC".to_string(),
                },
            ],
            service: Vec::new(),
            date: None,
        }]);
        assert!(html.contains("Shared with client · 2 revisions"), "{html}");
        assert!(html.contains("Previous versions"), "{html}");
        assert!(html.contains("<td>1 Nov 26 14:30 UTC</td>"), "{html}");
        assert!(html.contains("<td>Internal</td>"), "{html}");
        assert!(
            !html.contains("<td>2 Nov 26 09:00 UTC</td>"),
            "the operative revision is the row, not a previous version: {html}"
        );
    }

    #[test]
    fn a_chain_of_one_revision_has_no_previous_versions_table() {
        let html = render_documents(vec![LawyerDocRow {
            record_expense: false,
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
            filename: "agreement.pdf".to_string(),
            visibility: "internal".to_string(),
            move_from: None,
            path: String::new(),
            revisions: vec![LawyerDocRevision {
                id: "00000000-0000-0000-0000-0000000000aa".to_string(),
                filename: "agreement.pdf".to_string(),
                visibility: "internal".to_string(),
                created_at: "2 Nov 26 09:00 UTC".to_string(),
            }],
            service: Vec::new(),
            date: None,
        }]);
        assert!(html.contains("1 revision"), "{html}");
        assert!(!html.contains("Previous versions"), "{html}");
    }

    /// The tab is the Documents page's tree for this matter: the six standard folders always, a folder outside
    /// them flagged, files in their folders, and a link to a folder opening the folds down to it.
    #[test]
    fn the_tab_is_the_matters_folder_tree() {
        let row = |id: &str, path: &str| LawyerDocRow {
            record_expense: false,
            id: id.to_string(),
            filename: path.rsplit('/').next().unwrap().to_string(),
            visibility: "internal".to_string(),
            move_from: None,
            path: path.to_string(),
            revisions: Vec::new(),
            service: Vec::new(),
            date: None,
        };
        let view = view_with_documents(vec![
            row("a1", "onboarding/engagement.pdf"),
            row("a2", "Docket Filings/pleadings/motion.pdf"),
        ]);
        let html = dioxus_ssr::render_element(documents_table(&view));
        assert!(html.contains(r#"class="card dt""#), "{html}");
        for top in crate::workspace_documents::TOP {
            assert!(html.contains(&format!("<b>{top}</b>")), "{top}: {html}");
        }
        assert!(
            html.find("<b>Work Product</b>").unwrap() < html.find("<b>onboarding</b>").unwrap(),
            "{html}"
        );
        assert!(html.contains("Not a standard folder"), "{html}");
        assert!(
            html.contains(r#"href="/app/projects/sample-litigation/documents/a2""#),
            "{html}"
        );
        assert!(
            html.contains(r#"action="/app/projects/sample-litigation/documents""#),
            "the search: {html}"
        );
        assert!(
            html.contains("?expand=1") && html.contains("#document-upload"),
            "{html}"
        );
        assert!(
            !html.contains("<details class=\"dt-fold\" open"),
            "closed by default: {html}"
        );
        let linked = LawyerDetailView {
            document_folder: "Docket Filings/pleadings".into(),
            ..view
        };
        let html = dioxus_ssr::render_element(documents_table(&linked));
        assert_eq!(
            html.matches("<details class=\"dt-fold\" open").count(),
            2,
            "{html}"
        );
    }
}
