//! The lawyer workbench's documents panel: the grouped document table with its
//! Visibility column, per-revision history, and service lines, plus the rows
//! and server-side helpers it renders from
//! ([`crate::lawyer_project_detail`] composes the page around it).

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::lawyer_project_detail::LawyerDetailView;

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
                    .or_insert_with(|| format!("D.I. {}", entry.entry_number));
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
    let folder = crate::document_folder::Folder::open(
        &view.document_folder,
        view.documents.iter().map(|doc| {
            let path = if doc.path.is_empty() {
                &doc.filename
            } else {
                &doc.path
            };
            (path.as_str(), doc)
        }),
    );
    rsx! {
        {folder.navigation()}
        if folder.files.is_empty() && folder.directories.is_empty() {
            p { class: "projects-empty", "No documents yet." }
        } else if !folder.files.is_empty() {
            div { class: "nav-table-wrap",
                table { class: "nav-table",
                    thead {
                        tr {
                            th { scope: "col", "Filename" }
                            th { scope: "col", "Client access" }
                            th { scope: "col", "Revisions" }
                            th { scope: "col", "File actions" }
                        }
                    }
                    tbody {
                        for (name, doc) in &folder.files {
                            tr {
                                td {
                                    if doc.revisions.len() < 2 {
                                        a { class: "nav-link", href: "/app/projects/{view.code}/documents/{doc.id}", "{name}" }
                                    } else {
                                        details {
                                            summary {
                                                a { class: "nav-link", href: "/app/projects/{view.code}/documents/{doc.id}", "{name}" }
                                            }
                                            table { class: "nav-table",
                                                caption { "Previous versions" }
                                                thead {
                                                    tr {
                                                        th { scope: "col", "Filename" }
                                                        th { scope: "col", "Created at" }
                                                        th { scope: "col", "Client access" }
                                                        th { scope: "col", "Download" }
                                                    }
                                                }
                                                tbody {
                                                    // The first revision is the operative one the row already shows.
                                                    for revision in doc.revisions.iter().skip(1) {
                                                        tr {
                                                            td { a { class: "nav-link", href: "/app/projects/{view.code}/documents/{revision.id}", "{revision.filename}" } }
                                                            td { "{revision.created_at}" }
                                                            td { {access_label(&revision.visibility)} }
                                                            td { a { class: "nav-link", href: "/app/projects/{view.code}/documents/{revision.id}/download", "Download" } }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                td {
                                    {access_label(&doc.visibility)}
                                    if !doc.service.is_empty() {
                                        ul { class: "project-documents__service",
                                            for line in doc.service.iter() {
                                                li { "{line}" }
                                            }
                                        }
                                    }
                                }
                                td {
                                    if doc.revisions.is_empty() {
                                        "—"
                                    } else if doc.revisions.len() == 1 {
                                        "1 revision"
                                    } else {
                                        "{doc.revisions.len()} revisions"
                                    }
                                }
                                td {
                                    a { class: "nav-link", href: "/app/projects/{view.code}/documents/{doc.id}/download", "Download" }
                                    {move_form(view, doc, name)}
                                }
                            }
                        }
                    }
                }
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
            p { "This proposes a folder change in the Project repository." }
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
            id: "doc".into(),
            filename: "memo.pdf".into(),
            path: "Work Product/memo.pdf".into(),
            move_from: Some("Work Product".into()),
            visibility: "internal".into(),
            revisions: vec![],
            service: vec![],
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
    fn an_empty_document_table_shows_the_empty_state() {
        let html = dioxus_ssr::render_element(documents_table(&LawyerDetailView::default()));
        assert!(html.contains("No documents yet."), "{html}");
    }

    #[test]
    fn a_document_with_an_internal_operative_revision_reads_as_internal() {
        let html = render_documents(vec![LawyerDocRow {
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
            filename: "memo.pdf".to_string(),
            visibility: "internal".to_string(),
            move_from: None,
            path: String::new(),
            revisions: Vec::new(),
            service: Vec::new(),
        }]);
        assert!(html.contains("<td>Internal</td>"), "{html}");
    }

    #[test]
    fn a_document_with_a_client_visible_operative_revision_reads_as_shared() {
        let html = render_documents(vec![LawyerDocRow {
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
            filename: "retainer.pdf".to_string(),
            visibility: "shared".to_string(),
            move_from: None,
            path: String::new(),
            revisions: Vec::new(),
            service: Vec::new(),
        }]);
        assert!(html.contains("<td>Shared with client</td>"), "{html}");
    }

    /// LAW-124: a document's Service lines print beside its visibility,
    /// one per record, and a document with none prints no list.
    #[test]
    fn a_served_document_lists_each_service_beside_its_visibility() {
        let html = render_documents(vec![LawyerDocRow {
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
        }]);
        assert_eq!(html.matches("<li>Served ").count(), 2, "{html}");
        assert!(html.contains("project-documents__service"), "{html}");
        assert!(html.contains("counsel for Defendant (D.I. 12)"), "{html}");
        let none = render_documents(vec![LawyerDocRow {
            id: "b".into(),
            filename: "letter.pdf".into(),
            visibility: "internal".into(),
            move_from: None,
            path: String::new(),
            revisions: Vec::new(),
            service: Vec::new(),
        }]);
        assert!(!none.contains("project-documents__service"), "{none}");
    }

    #[test]
    fn a_slugless_one_off_asset_still_shows_the_visibility_column() {
        // Empty `revisions` is exactly the one-off-asset shape (#511's
        // `NULL`-slug rows never enter a chain), and the column still renders.
        let html = render_documents(vec![LawyerDocRow {
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
            filename: "inbound-attachment.pdf".to_string(),
            visibility: "internal".to_string(),
            move_from: None,
            path: String::new(),
            revisions: Vec::new(),
            service: Vec::new(),
        }]);
        assert!(html.contains("Client access"), "{html}");
        assert!(html.contains("<td>Internal</td>"), "{html}");
    }

    #[test]
    fn a_chain_whose_revisions_disagree_shows_the_operative_value_and_each_revisions_own() {
        let html = render_documents(vec![LawyerDocRow {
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
        }]);
        assert!(html.contains("<td>Shared with client</td>"), "{html}");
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
        }]);
        assert!(html.contains("1 revision"), "{html}");
        assert!(!html.contains("Previous versions"), "{html}");
    }

    #[test]
    fn documents_list_only_populated_folders_and_keep_nested_paths_browsable() {
        let row = |id: &str, path: &str| LawyerDocRow {
            id: id.to_string(),
            filename: path.rsplit('/').next().unwrap().to_string(),
            visibility: "internal".to_string(),
            move_from: None,
            path: path.to_string(),
            revisions: Vec::new(),
            service: Vec::new(),
        };
        let view = LawyerDetailView {
            document_move_folders: vec!["Docket Filings".to_string(), "Work Product".to_string()],
            document_folder: "Work Product".into(),
            ..view_with_documents(vec![
                row(
                    "00000000-0000-0000-0000-0000000000a1",
                    "onboarding/engagement.pdf",
                ),
                row(
                    "00000000-0000-0000-0000-0000000000a2",
                    "Docket Filings/pleadings/motion.pdf",
                ),
            ])
        };
        let html = dioxus_ssr::render_element(documents_table(&view));
        let docket = html.find(">Docket Filings<").unwrap();
        let onboarding = html.find(">onboarding<").unwrap();
        assert!(docket < onboarding, "{html}");
        assert!(!html.contains(">Work Product<"), "{html}");
        assert!(!html.contains("document-breadcrumb"), "{html}");
        assert!(!html.contains("motion.pdf"), "{html}");
        let nested = LawyerDetailView {
            document_folder: "Docket Filings/pleadings".into(),
            ..view
        };
        let html = dioxus_ssr::render_element(documents_table(&nested));
        assert!(html.contains(">motion.pdf<"), "{html}");
        assert!(html.contains("?folder=Docket%20Filings"), "{html}");
        assert!(html.contains(r#"aria-current="page""#), "{html}");
        assert!(!html.contains("engagement.pdf"), "{html}");
    }
}
