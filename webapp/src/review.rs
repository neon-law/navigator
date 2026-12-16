//! The comment-only client document-review page
//! (`/portal/projects/{project_code}/review/{doc_id}`) as a Dioxus component (#641 Phase
//! 3).
//!
//! A client reads one attorney-reviewed draft (a will, a trust, a directive) and
//! leaves comments anchored to a text range; the surface is read-only, a comment
//! is the only thing the client writes. Row-scoped to the matter like the rest
//! of `/app/*`: a non-participant gets `404`, and a `draft`-status row also
//! `404`s (a draft is only reachable once an attorney has advanced it past
//! `draft` — the human-in-the-loop gate).
//!
//! Everything is server-rendered: the sanitized draft body (raw HTML,
//! `dangerous_inner_html`), the comment thread, and a native comment form that
//! posts to `…/comments` with the CSRF token and the draft revision it was read
//! at. The layout CSS lives in the theme stylesheet (`.document-review-page`).

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "server")]
use crate::csrf::CsrfToken;

/// The rendered review page — every field wasm-safe.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ReviewView {
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    pub project_id: String,
    pub project_code: String,
    pub doc_id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    /// The attorney-reviewed, server-sanitized draft body as HTML.
    pub body_html: String,
    /// The draft revision the reader sees; the comment form posts it back so
    /// a comment is never anchored to a revision the reader did not read.
    pub version: String,
    pub comments: Vec<ReviewComment>,
    pub csrf_token: String,
}

/// One comment in the server-rendered thread.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ReviewComment {
    pub author: String,
    /// The passage commented on; empty for a comment on the whole draft.
    pub quoted_text: String,
    pub body: String,
    pub resolved: bool,
}

/// Fetch one review draft for the signed-in client. Refuses a non-participant,
/// an unknown/other-matter doc, and a `draft`-status row with `404`; a query
/// failure is `500`.
#[server]
pub async fn get_review() -> Result<ReviewView, ServerFnError> {
    let axum::extract::Path((project_code, doc_id)) =
        dioxus_fullstack_core::FullstackContext::extract::<
            axum::extract::Path<(String, uuid::Uuid)>,
            _,
        >()
        .await?;
    let csrf_token =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<CsrfToken>, _>()
            .await
            .map(|axum::Extension(token)| token.0)
            .unwrap_or_default();
    let person_id = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::portal_project_list::PersonId>,
        _,
    >()
    .await
    .ok()
    .and_then(|axum::Extension(pid)| pid.0)
    .and_then(|raw| raw.parse::<uuid::Uuid>().ok());

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    // The draft's link names its matter by code. A code naming no matter is the
    // same refusal a non-participant gets, so neither reveals the other's case.
    let Some(project_id) = store::projects::id_for_code(&application_store, &project_code).await
    else {
        dioxus_fullstack_core::FullstackContext::commit_http_status(
            axum::http::StatusCode::NOT_FOUND,
            None,
        );
        return Ok(ReviewView {
            csrf_token: csrf_token.clone(),
            ..ReviewView::default()
        });
    };

    // Visibility: the client lens gates the matter, and a draft is only reachable
    // once an attorney advanced it past `draft`. Any failure of these checks is
    // the same 404 — the draft "doesn't exist" for the caller.
    let not_found = |project_id: uuid::Uuid, doc_id: uuid::Uuid| {
        dioxus_fullstack_core::FullstackContext::commit_http_status(
            axum::http::StatusCode::NOT_FOUND,
            None,
        );
        Ok(ReviewView {
            project_id: project_id.to_string(),
            doc_id: doc_id.to_string(),
            csrf_token: csrf_token.clone(),
            ..ReviewView::default()
        })
    };

    let Some(doc) = store::review_documents::by_id(&application_store, doc_id)
        .await
        .map_err(server_error)?
    else {
        return not_found(project_id, doc_id);
    };
    let Some(notation) = store::notations::find_by_id(&application_store, doc.notation_id)
        .await
        .map_err(server_error)?
    else {
        return not_found(project_id, doc_id);
    };
    if notation.project_id != project_id
        || !store::access::can_see_project_as_client(&application_store, person_id, project_id)
            .await
            .map_err(server_error)?
        || doc.status == store::review_documents::STATUS_DRAFT
    {
        return not_found(project_id, doc_id);
    }

    let comments = store::document_comments::for_review_document(&application_store, doc.id)
        .await
        .map_err(server_error)?;
    let comments = thread(&application_store, comments)
        .await
        .map_err(server_error)?;
    let Some(project) = store::projects::find_by_id(&application_store, project_id)
        .await
        .map_err(server_error)?
    else {
        return not_found(project_id, doc_id);
    };

    Ok(ReviewView {
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        project_id: project_id.to_string(),
        project_code: project.code,
        doc_id: doc.id.to_string(),
        title: doc.title,
        kind: doc.kind,
        status: doc.status,
        body_html: doc.body_html,
        version: doc.updated_at.to_rfc3339(),
        comments,
        csrf_token,
    })
}

/// The comment thread with each author's display name, in one read.
#[cfg(feature = "server")]
async fn thread(
    application_store: &store::application_store::ApplicationStore,
    comments: Vec<store::document_comments::DocumentComment>,
) -> Result<Vec<ReviewComment>, store::persons::PersonError> {
    let author_ids: Vec<uuid::Uuid> = comments.iter().map(|c| c.person_id).collect();
    let authors = store::persons::find_by_ids(application_store, &author_ids).await?;
    Ok(comments
        .into_iter()
        .map(|c| ReviewComment {
            author: authors
                .iter()
                .find(|p| p.id == c.person_id)
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            quoted_text: c.quoted_text,
            body: c.body,
            resolved: c.resolved,
        })
        .collect())
}

/// Commit a `500` and wrap a query error.
#[cfg(feature = "server")]
fn server_error(e: impl std::fmt::Display) -> ServerFnError {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        None,
    );
    ServerFnError::new(e.to_string())
}

/// The comment-only client document-review page, server-side rendered: the
/// document, its comment thread, and a native comment form.
#[component]
pub fn Review() -> Element {
    let resource = use_server_future(get_review)?;

    let view = match &*resource.read() {
        Some(Ok(view)) if !view.title.is_empty() => view.clone(),
        Some(Ok(_)) => {
            return rsx! {
                main { id: "review", p { "That document was not found." } }
            }
        }
        Some(Err(_)) => {
            return rsx! {
                main { id: "review", p { "Failed to load this document." } }
            }
        }
        None => {
            return rsx! {
                main { id: "review", p { "Loading…" } }
            }
        }
    };

    rsx! {
        document::Title { "{view.title}" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }
        ReviewBody { view }
    }
}

/// The document, its thread, and the comment form.
#[component]
fn ReviewBody(view: ReviewView) -> Element {
    rsx! {
        main { id: "review", class: "nav-theme document-review-page",
            nav { class: "portal-detail__back",
                a { class: "nav-link", href: "/portal/projects/{view.project_code}", "← Back to your project" }
            }
            header {
                h1 { "{view.title}" }
                p {
                    span { class: "status-chip", "{view.kind}" }
                    " "
                    span { class: "status-chip", "{view.status}" }
                }
                p { class: "nav-muted",
                    "Read your document below and leave comments beside it — you can't edit the document here, only comment. Nothing is final until you've had your say."
                }
            }
            div { class: "document-review",
                article { class: "nr-document portal-card",
                    dangerous_inner_html: "{view.body_html}",
                }
                aside { id: "comments", class: "nr-sidebar", "aria-label": "Comments",
                    h2 { "Comments" }
                    if view.comments.is_empty() {
                        p { class: "nav-muted", "No comments yet." }
                    }
                    ol { class: "nr-comment-list",
                        for comment in view.comments.iter() {
                            li { class: if comment.resolved { "nr-comment nr-comment--resolved" } else { "nr-comment" },
                                if comment.quoted_text.is_empty() {
                                    p { class: "nav-muted", "On the whole document" }
                                } else {
                                    blockquote { "{comment.quoted_text}" }
                                }
                                p { "{comment.body}" }
                                p { class: "nav-muted",
                                    "{comment.author}"
                                    if comment.resolved { " · resolved" }
                                }
                            }
                        }
                    }
                    form { class: "nr-composer", method: "post",
                        action: "/portal/projects/{view.project_code}/review/{view.doc_id}/comments",
                        input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                        input { r#type: "hidden", name: "version", value: "{view.version}" }
                        label { r#for: "nr-quoted", "Passage (optional)" }
                        textarea { class: "nav-input", id: "nr-quoted", name: "quoted_text", rows: "2",
                            placeholder: "Copy the words you're commenting on",
                        }
                        label { r#for: "nr-body", "Your comment" }
                        textarea { class: "nav-input", id: "nr-body", name: "body", rows: "4", required: true }
                        button { r#type: "submit", class: "nav-btn nav-btn--primary", "Add comment" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thread_and_comment_form_render_without_scripts() {
        let mut dom = VirtualDom::new_with_props(
            ReviewBody,
            ReviewBodyProps {
                view: ReviewView {
                    project_code: "sample-estate".into(),
                    doc_id: "doc-1".into(),
                    title: "Will".into(),
                    body_html: "<p>I leave the house to Ada.</p>".into(),
                    version: "2030-01-01T00:00:00+00:00".into(),
                    csrf_token: "synthetic-token".into(),
                    comments: vec![ReviewComment {
                        author: "Synthetic Client".into(),
                        quoted_text: "the house".into(),
                        body: "Which house?".into(),
                        resolved: false,
                    }],
                    ..ReviewView::default()
                },
            },
        );
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        for expected in [
            r#"action="/portal/projects/sample-estate/review/doc-1/comments""#,
            r#"name="_csrf" value="synthetic-token""#,
            r#"name="version" value="2030-01-01T00:00:00+00:00""#,
            "<blockquote>the house</blockquote>",
            "Which house?",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        assert!(!html.contains("<script"), "{html}");
    }
}
