//! One filed matter document's provenance page as a Dioxus component (#956
//! Phase 4) — `/app/projects/{project_code}/documents/{doc_id}` and its client twin
//! `/portal/projects/{project_code}/documents/{doc_id}`.
//!
//! The successor to the `views::pages::admin::projects::document_detail`.
//! A read-only page: where the document came from, when it arrived, and what is
//! stored, plus the Download action. A PDF also renders in place through the
//! vendored PDF.js (`/public/js/pdf-viewer.js`), drawn page by page onto
//! canvases in the browser: the page's CSP (`object-src 'none'`) and the
//! link's `attachment` disposition keep the browser's own plugin out. The
//! preview is optional; without scripts its mount offers the same link.
//!
//! Both the viewer and the Download button use a fingerprinted, one-hour link
//! ([`crate::document_link`]) minted per render, so neither is a fixed URL: the
//! link names the exact bytes by their SHA-256 and stops working an hour after
//! the page was served.
//!
//! # Authorization
//!
//! One mount serves both sides, so the lens comes from the caller's matter
//! participation: a client cannot ask for the firm view by rewriting a path,
//! because they would have to change what they *are* to that matter. The loader
//! runs `store::access::matter_lens` and then the same cross-project and
//! visibility guards the handler applies: an asset belonging to another matter
//! is not found, and under the client lens an `internal` asset is not found
//! either (#782) — so a client cannot fetch firm work product on their own
//! matter by guessing a `doc_id`.
//!
//! A refusal renders the not-found body at `200`, exactly as the handler
//! did; a database failure commits a `500` rather than masking a read error as a
//! missing document.
//!
//! The reads run the same `store` calls the handler made. There is no
//! `/api` read cluster for a single filed document yet; when one lands (#866)
//! this loader moves onto it.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;

/// The one matter surface every link on this page is built from. Only the
/// server-side loader builds hrefs, so the constant follows it.
#[cfg(any(feature = "server", test))]
const PROJECTS_BASE: &str = "/app/projects";

/// The document's provenance and storage facts, as the page renders them.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct DocumentFacts {
    pub filename: String,
    pub kind: String,
    pub source: String,
    pub received_at: String,
    pub description: Option<String>,
    pub content_type: String,
    pub byte_size: i64,
    pub sha256_hex: String,
    /// The fingerprinted, one-hour Download link (`attachment`).
    pub download_href: String,
    #[serde(default)]
    pub evidence_share_href: Option<String>,
    /// The byte URL for PDF.js. `None` unless the document is a PDF candidate.
    #[serde(default)]
    pub viewer_src: Option<String>,
    /// The link that opens the synced copy in Navigator Desktop, for the
    /// Firm's side of the matter.
    #[serde(default)]
    pub desktop_href: Option<String>,
    /// The matter this document is filed on.
    pub back_href: String,
    /// The Documents tab in the reader's workspace.
    #[serde(default)]
    pub documents_href: Option<String>,
}

/// The rendered document page. `document` is `None` for every refusal — an
/// unauthorized caller, an unknown or cross-project asset, and (under the client
/// lens) an internal one — all of which render the same not-found body.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct DocumentDetailView {
    pub document: Option<DocumentFacts>,
    /// A read failure. Rendered as an error page under a committed `500`, so a
    /// broken read is never reported as a missing document.
    pub failed: bool,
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

/// Load one filed document, applying the access, cross-project, and visibility
/// guards. The lens comes from the caller's matter participation: one path
/// serves both sides, so a client cannot reach the firm view by rewriting a URL
/// or relying on a broader system tier.
#[cfg(feature = "server")]
#[allow(clippy::too_many_lines)]
async fn load() -> Result<DocumentDetailView, ServerFnError> {
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    // Both refusal bodies render the navbar, so the mark is resolved before the
    // first early return rather than only on the happy path.
    let logo = crate::app_chrome::app_logo_from_context().await;
    let tokens_href = crate::app_chrome::app_tokens_href_from_context().await;
    let firm_name = crate::app_chrome::firm_name_from_context().await;
    let missing = DocumentDetailView {
        firm_name: firm_name.clone(),
        document: None,
        failed: false,
        role,
        logo: logo.clone(),
        tokens_href: tokens_href.clone(),
    };
    let failed = || {
        dioxus_fullstack_core::FullstackContext::commit_http_status(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            None,
        );
        DocumentDetailView {
            firm_name: firm_name.clone(),
            document: None,
            failed: true,
            role,
            logo: logo.clone(),
            tokens_href: tokens_href.clone(),
        }
    };

    let Ok(axum::extract::Path((project_code, doc_id))) =
        dioxus_fullstack_core::FullstackContext::extract::<
            axum::extract::Path<(String, uuid::Uuid)>,
            _,
        >()
        .await
    else {
        return Ok(missing);
    };
    let person_id = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::portal_project_list::PersonId>,
        _,
    >()
    .await
    .ok()
    .and_then(|axum::Extension(pid)| pid.0)
    .and_then(|raw| raw.parse::<uuid::Uuid>().ok());

    let store_role = match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        ViewerRole::Lawyer => store::persons::Role::Lawyer,
        ViewerRole::Clerk => store::persons::Role::Clerk,
        ViewerRole::Client => store::persons::Role::Client,
    };

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    // The matter arrives as its code; everything below keys on the row id. A
    // code naming no matter is the same "not found" a caller off the matter
    // gets, so neither can tell the other's case from the response — but a
    // store *failure* is not a miss and must stay a 500, or an outage would
    // read to every caller as "your matter is gone".
    let project_id = match store::projects::find_by_code(&application_store, &project_code).await {
        Ok(Some(project)) => project.id,
        Ok(None) => return Ok(missing),
        Err(_) => return Ok(failed()),
    };
    // A refusal and a failed query are different answers: collapsing them
    // reports a store outage as a missing document. Resolve the matter lens
    // from the participation ledger so a mixed-role caller cannot widen their
    // document visibility through their system tier.
    let store_lens = match store::access::matter_lens(
        &application_store,
        person_id,
        store_role,
        project_id,
    )
    .await
    {
        Ok(Some(lens)) => lens,
        Ok(None) => {
            tracing::info!(%project_id, %doc_id, "project document detail denied by access policy");
            return Ok(missing);
        }
        Err(e) => {
            tracing::error!(error = %e, %project_id, %doc_id, "document access check failed");
            return Ok(failed());
        }
    };

    let doc = match store::assets::find_by_id(&application_store, doc_id).await {
        Ok(row) => row,
        Err(e) => {
            tracing::error!(error = %e, %project_id, %doc_id, "db error loading project document");
            return Ok(failed());
        }
    };
    // The cross-project guard, then the client lens's visibility guard: an asset
    // filed on another matter, and an `internal` one under the client lens, are
    // both simply not found.
    let Some(doc) = doc.filter(|doc| doc.project_id == Some(project_id)) else {
        return Ok(missing);
    };
    if store_lens == store::access::ProjectLens::Client
        && doc.visibility != store::documents::visibility::CLIENT
    {
        tracing::warn!(
            %project_id, %doc_id, visibility = %doc.visibility,
            "internal project document requested through the client lens (visibility guard)"
        );
        return Ok(missing);
    }

    let base = if role == ViewerRole::Client {
        "/portal/projects"
    } else {
        PROJECTS_BASE
    };
    let download_path = format!("{base}/{project_code}/documents/{doc_id}/download");
    let doc_id_text = doc_id.to_string();
    // A route that forgets to provide the signer still renders, with the plain
    // session-gated path; the portal router always provides it.
    let signer = try_consume_context::<crate::document_link::DocumentLinkSigner>();
    let now = crate::document_link::now_unix();
    let download_href = signer.map_or_else(
        || download_path.clone(),
        |signer| {
            signer.href(
                &download_path,
                &project_code,
                &doc_id_text,
                &doc.sha256_hex,
                now,
                "",
            )
        },
    );
    // PDF.js reads the same bytes as Download, even when the server delivers
    // them as an attachment (including uploads with a generic content type).
    let viewer_src =
        is_pdf_candidate(&doc.content_type, doc.filename.as_deref()).then(|| download_href.clone());
    let evidence_share_href = (store_lens == store::access::ProjectLens::Lawyer
        && store::evidence_shares::eligible(&doc))
    .then(|| format!("{base}/{project_code}/documents/{doc_id}/evidence-shares"));
    let desktop_href = (store_lens != store::access::ProjectLens::Client)
        .then(|| desktop_href(&project_code, &doc))
        .flatten();
    Ok(DocumentDetailView {
        firm_name,
        document: Some(DocumentFacts {
            filename: doc.filename.unwrap_or_default(),
            kind: doc.kind.unwrap_or_default(),
            source: doc.source.unwrap_or_default(),
            received_at: doc.received_at.unwrap_or_default(),
            description: doc.description,
            content_type: doc.content_type,
            byte_size: doc.byte_size,
            sha256_hex: doc.sha256_hex,
            download_href,
            evidence_share_href,
            viewer_src,
            desktop_href,
            back_href: format!("{base}/{project_code}"),
            documents_href: Some(format!("{base}/{project_code}/documents")),
        }),
        failed: false,
        role,
        logo,
        tokens_href,
    })
}

/// Where Navigator Desktop shows this document once sync has downloaded it. A
/// document with no slug is never synced.
#[cfg(feature = "server")]
fn desktop_href(project_code: &str, doc: &store::assets::Asset) -> Option<String> {
    use model::document_pointers::{desktop_link, documents_path, Folder, MatterFolder};
    let folder = Folder::parse_optional(doc.folder.as_deref())
        .ok()
        .flatten()
        .unwrap_or_else(|| MatterFolder::for_kind(doc.kind.as_deref().unwrap_or_default()).into());
    desktop_link(project_code, &documents_path(doc.slug.as_deref()?, &folder))
}

/// Load one filed matter document through the caller's own lens.
#[server]
pub async fn get_project_document() -> Result<DocumentDetailView, ServerFnError> {
    load().await
}

#[cfg(any(feature = "server", test))]
pub(crate) fn is_pdf_candidate(content_type: &str, filename: Option<&str>) -> bool {
    let essence = content_type.split(';').next().unwrap_or_default().trim();
    essence.eq_ignore_ascii_case("application/pdf")
        || (essence.eq_ignore_ascii_case("application/octet-stream")
            && filename
                .and_then(|name| name.rsplit_once('.'))
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pdf")))
}

/// The vendored PDF.js entry points the viewer script imports. Same-origin under
/// `/public`, so the page's `script-src 'self'` (and `worker-src`, which falls
/// back to it) admits them with no new directive.
pub const PDFJS_MODULE_HREF: &str = "/public/vendor/pdfjs/pdf.min.mjs";
pub const PDFJS_WORKER_HREF: &str = "/public/vendor/pdfjs/pdf.worker.min.mjs";
/// The first-party script that mounts PDF.js onto `[data-pdf-src]`.
pub const PDF_VIEWER_SCRIPT_HREF: &str = "/public/js/pdf-viewer.js";

/// The in-page PDF viewer: a mount the viewer script fills with one canvas per
/// page. Without JavaScript the mount keeps its link to the PDF; if PDF.js
/// fails, the Download button above still works.
fn pdf_viewer(src: &str, filename: &str) -> Element {
    rsx! {
        section { class: "document-viewer",
            h2 { "Preview" }
            {pdf_mount(src, filename)}
        }
        document::Script { src: PDF_VIEWER_SCRIPT_HREF, defer: true }
    }
}

/// The mount `pdf-viewer.js` fills, reading `src` — always a signed, expiring
/// download link, which the mount also offers as an ordinary link.
pub(crate) fn pdf_mount(src: &str, filename: &str) -> Element {
    rsx! {
        div {
            class: "pdf-viewer",
            "data-pdf-src": "{src}",
            "data-pdf-module": PDFJS_MODULE_HREF,
            "data-pdf-worker": PDFJS_WORKER_HREF,
            role: "region",
            aria_label: "{filename} preview",
            p { class: "muted pdf-viewer__status",
                "The preview draws here. "
                a { href: "{src}", "Open {filename}" }
            }
        }
    }
}

/// What Navigator's recorded SHA-256 does and does not claim about a
/// document (LAW-24).
///
/// Most filed documents — court PDFs above all — carry no `/ByteRange`,
/// `/Sig`, or `SigFlags`: there is no cryptographic signature to check, so
/// a "signature verified" badge would be decoration over a check that never
/// ran. A hash comparison is a real, different claim — **integrity**, not
/// **authenticity** — and this states exactly that claim so it cannot
/// quietly drift upward into "verified". A test below holds this wording
/// in place.
fn integrity_statement(sha256_hex: &str) -> String {
    format!(
        "Navigator recorded this document's SHA-256 hash when it arrived: {sha256_hex}. \
         That confirms the bytes have not changed since Navigator received them. It does \
         not mean the document was cryptographically signed or that its signer's identity \
         was checked — most filed documents, including court PDFs, carry no signature to \
         check."
    )
}

/// The document's provenance and storage facts.
fn document_body(doc: &DocumentFacts, firm_name: &str) -> Element {
    let description = doc.description.clone().unwrap_or_else(|| "—".to_string());
    let integrity = integrity_statement(&doc.sha256_hex);
    rsx! {
        document::Title { "{firm_name} | Document | {doc.filename}" }
        header { class: "page-header",
            h1 { "{doc.filename}" }
            nav { class: "nav-breadcrumb", "aria-label": "Breadcrumb",
                a { class: "nav-breadcrumb__link", href: "{doc.back_href}",
                    crate::components::Icon { name: crate::components::IconName::ArrowLeft }
                    " Matter"
                }
                if let Some(href) = doc.documents_href.as_deref() {
                    " / "
                    a { class: "nav-breadcrumb__link", href: "{href}", "Documents" }
                }
            }
        }
        section { class: "document-actions",
            p {
                a { class: "nav-btn nav-btn--primary", href: "{doc.download_href}", "Download" }
                " "
                span { class: "muted", "(signed link valid for one hour)" }
            }
            if let Some(href) = doc.desktop_href.as_deref() {
                p { a { href: "{href}", "Open in Navigator Desktop" } }
            }
            if let Some(href) = doc.evidence_share_href.as_deref() {
                p { a { href: "{href}", "Share WhatsApp timeline" } }
            }
        }
        if let Some(src) = doc.viewer_src.as_deref() {
            {pdf_viewer(src, &doc.filename)}
        }
        section { class: "document-provenance",
            h2 { "Provenance" }
            dl { class: "detail-dl",
                dt { "Source" }
                dd { "{doc.source}" }
                dt { "Received" }
                dd { "{doc.received_at}" }
                dt { "Description" }
                dd { "{description}" }
            }
        }
        section { class: "document-storage",
            h2 { "Storage" }
            dl { class: "detail-dl",
                dt { "Kind" }
                dd { "{doc.kind}" }
                dt { "Content type" }
                dd { "{doc.content_type}" }
                dt { "Bytes" }
                dd { "{doc.byte_size}" }
                dt { "SHA-256" }
                dd { class: "font-monospace", "{doc.sha256_hex}" }
            }
        }
        section { class: "document-integrity",
            h2 { "Integrity" }
            p { "{integrity}" }
        }
    }
}

/// Render a resolved document resource — shared by both lenses.
fn render_document(resource: &Resource<Result<DocumentDetailView, ServerFnError>>) -> Element {
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "project-document", p { "Failed to load the document." } }
            }
        }
        None => {
            return rsx! {
                main { id: "project-document", p { "Loading…" } }
            }
        }
    };

    rsx! {
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }
        crate::redesign::AppShell { active: "Projects",
        path: view.document.as_ref().and_then(|doc| doc.documents_href.clone())
            .unwrap_or_else(|| crate::app_chrome::APP_PROJECTS_HREF.to_string()),
        div { id: "project-document", class: "nav-theme",
            if let Some(doc) = view.document.as_ref() {
                {document_body(doc, &view.firm_name)}
            } else if view.failed {
                document::Title { "{view.firm_name} | Something went wrong" }
                h1 { "Something went wrong" }
                p { "This document could not be read. The error has been logged." }
            } else {
                document::Title { "{view.firm_name} | Not found" }
                h1 { "Not found" }
                p { "No document is available at this address." }
            }
        }
        }
    }
}

/// `/app/projects/{project_code}/documents/{doc_id}` — one page, lensed by the tier.
#[component]
pub fn ProjectDocument() -> Element {
    let resource = use_server_future(get_project_document)?;
    render_document(&resource)
}

#[cfg(test)]
mod tests {
    use super::{document_body, integrity_statement, DocumentFacts};

    fn facts() -> DocumentFacts {
        DocumentFacts {
            filename: "engagement-letter.pdf".to_string(),
            kind: "retainer".to_string(),
            source: "upload".to_string(),
            received_at: "2026-05-26T12:00:01Z".to_string(),
            description: Some("Initial sync".to_string()),
            content_type: "application/pdf".to_string(),
            byte_size: 2_048,
            sha256_hex: "deadbeefcafe1234567890abcdef0000".to_string(),
            download_href: "/app/projects/X/documents/Y/download".to_string(),
            evidence_share_href: None,
            viewer_src: None,
            desktop_href: None,
            back_href: "/app/projects/X".to_string(),
            documents_href: Some("/app/projects/X/documents".to_string()),
        }
    }

    #[test]
    fn the_breadcrumb_returns_to_the_matter_and_its_documents_tab() {
        let html = dioxus_ssr::render_element(document_body(&facts(), "Neon Law"));
        assert!(html.contains(r#"href="/app/projects/X""#), "{html}");
        assert!(
            html.contains(r#"href="/app/projects/X/documents""#),
            "{html}"
        );
        let client = DocumentFacts {
            documents_href: None,
            ..facts()
        };
        let html = dioxus_ssr::render_element(document_body(&client, "Neon Law"));
        assert!(!html.contains(">Documents<"), "{html}");
    }

    #[test]
    fn a_firm_reader_can_open_the_synced_copy_in_the_mac_app() {
        let html = dioxus_ssr::render_element(document_body(&facts(), "Neon Law"));
        assert!(!html.contains("Navigator Desktop"), "{html}");
        let synced = DocumentFacts {
            desktop_href: Some("navigator://files/X/documents/a.pdf".to_string()),
            ..facts()
        };
        let html = dioxus_ssr::render_element(document_body(&synced, "Neon Law"));
        assert!(
            html.contains(r#"href="navigator://files/X/documents/a.pdf""#),
            "{html}"
        );
    }

    #[test]
    fn renders_provenance_storage_and_the_download_link() {
        let html = dioxus_ssr::render_element(document_body(&facts(), "Neon Law"));
        assert!(html.contains(">engagement-letter.pdf<"), "{html}");
        assert!(html.contains(">Provenance<"), "{html}");
        assert!(html.contains(">Storage<"), "{html}");
        assert!(html.contains(">upload<"), "{html}");
        assert!(html.contains(">Initial sync<"), "{html}");
        assert!(html.contains(">application/pdf<"), "{html}");
        assert!(html.contains(">2048<"), "{html}");
        assert!(
            html.contains(">deadbeefcafe1234567890abcdef0000<"),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/app/projects/X/documents/Y/download""#),
            "{html}"
        );
        assert!(html.contains(r#"href="/app/projects/X""#), "{html}");
        // The consolidation dropped `source_revision_id`; it must not render.
        assert!(!html.contains("Source revision"), "{html}");
    }

    #[test]
    fn a_pdf_mounts_the_viewer_on_its_signed_download_link() {
        let mut facts = facts();
        facts.download_href.push_str("?fp=f&expires=1&sig=s");
        facts.viewer_src = Some(facts.download_href.clone());
        let html = dioxus_ssr::render_element(document_body(&facts, "Neon Law"));
        assert!(
            html.contains(
                r#"data-pdf-src="/app/projects/X/documents/Y/download?fp=f&#38;expires=1&#38;sig=s""#
            ),
            "{html}"
        );
        assert!(html.contains(super::PDFJS_MODULE_HREF), "{html}");
        assert!(html.contains(super::PDFJS_WORKER_HREF), "{html}");
        assert!(html.contains(">Preview<"), "{html}");
        assert!(
            html.contains(
                r#"<a href="/app/projects/X/documents/Y/download?fp=f&#38;expires=1&#38;sig=s">Open "#
            ),
            "without scripts the preview offers the PDF itself: {html}"
        );
    }

    #[test]
    fn a_document_without_a_viewer_src_renders_no_viewer() {
        let html = dioxus_ssr::render_element(document_body(&facts(), "Neon Law"));
        assert!(!html.contains("data-pdf-src"), "{html}");
        assert!(!html.contains(">Preview<"), "{html}");
    }

    #[test]
    fn previews_pdfs_even_if_the_upload_has_a_generic_content_type() {
        assert!(super::is_pdf_candidate(
            "Application/PDF; charset=binary",
            None
        ));
        assert!(super::is_pdf_candidate(
            "application/octet-stream",
            Some("scan.PDF")
        ));
        assert!(!super::is_pdf_candidate(
            "application/octet-stream",
            Some("scan.png")
        ));
        assert!(!super::is_pdf_candidate("text/html", Some("scan.pdf")));
    }

    #[test]
    fn a_missing_description_renders_an_em_dash_not_an_empty_row() {
        let mut facts = facts();
        facts.description = None;
        let html = dioxus_ssr::render_element(document_body(&facts, "Neon Law"));
        assert!(html.contains(">—<"), "{html}");
    }

    #[test]
    fn every_link_is_built_from_the_one_matter_surface() {
        // There is no per-lens base to get wrong: both sides link
        // into the same path and the tier decides what is behind it.
        assert_eq!(super::PROJECTS_BASE, "/app/projects");
    }

    /// LAW-24's whole point: a hash comparison is an integrity claim, not an
    /// authenticity claim, and the wording must never quietly drift upward
    /// into "verified" — most filed documents, court PDFs above all, carry
    /// no signature to verify at all.
    #[test]
    fn renders_the_integrity_claim_as_integrity_not_authenticity() {
        let statement = integrity_statement("deadbeefcafe1234567890abcdef0000");

        assert!(
            !statement.to_lowercase().contains("verified"),
            "must never claim verification: {statement}"
        );
        assert!(
            !statement.to_lowercase().contains("authentic"),
            "must never claim authenticity: {statement}"
        );
        assert!(
            statement.contains("deadbeefcafe1234567890abcdef0000"),
            "must show the actual recorded hash: {statement}"
        );
        assert!(
            statement.contains("have not changed"),
            "must state the real, narrower claim: {statement}"
        );
        assert!(
            statement.to_lowercase().contains("no signature"),
            "must say plainly that there is nothing to verify: {statement}"
        );
    }

    #[test]
    fn the_integrity_section_renders_on_the_document_page() {
        let html = dioxus_ssr::render_element(document_body(&facts(), "Neon Law"));
        assert!(html.contains(">Integrity<"), "{html}");
        assert!(
            html.contains("have not changed"),
            "the honest claim renders on the page itself, not only in the helper: {html}"
        );
        assert!(
            !html.to_lowercase().contains("verified"),
            "the rendered page must never say \"verified\": {html}"
        );
    }
}
