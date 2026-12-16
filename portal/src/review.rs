//! `/app/projects/{project_code}/review/:doc_id` — the comment-only client
//! review surface.
//!
//! A client reads one attorney-reviewed draft (a will, a trust, a
//! directive) and leaves comments anchored to a text range. The surface
//! is read-only: a comment is the only thing the client writes. The page
//! is row-scoped to the matter exactly like the rest of `/app/projects/*` — a
//! non-participant gets `404`, never `403`. A draft is only reachable
//! once an attorney has advanced it past `draft` (the human-in-the-loop
//! gate the marketing copy promises): a `draft`-status row 404s here.
//!
//! The page (`GET …/review/:doc_id`, Dioxus) renders the document, its
//! comment thread, and a native comment form; the form posts to
//! `POST …/review/:doc_id/comments` (form-encoded, CSRF-checked), which
//! redirects back to the thread.

use axum::extract::{Extension, OriginalUri, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use uuid::Uuid;

use store::persons::Role;
use store::review_documents::STATUS_DRAFT;

use crate::session::SessionData;

/// Resolve `(project_id, doc_id)` to a client-visible review document,
/// or a `404` response. Enforces, in order: the document exists, it
/// belongs to a notation in *this* project, the caller may see the
/// project, and the draft has been advanced past `draft` so a client
/// never sees an un-reviewed document.
async fn visible_review_document(
    application_store: &store::application_store::ApplicationStore,
    session: &SessionData,
    project_id: Uuid,
    doc_id: Uuid,
) -> Result<store::review_documents::ReviewDocument, Response> {
    let doc = store::review_documents::by_id(application_store, doc_id)
        .await
        .ok()
        .flatten()
        .ok_or_else(not_found)?;

    let notation = store::notations::find_by_id(application_store, doc.notation_id)
        .await
        .ok()
        .flatten()
        .ok_or_else(not_found)?;
    if notation.project_id != project_id {
        return Err(not_found());
    }

    let visible = crate::client_portal::access()
        .can_see_project_as_client(
            application_store,
            session.person_id,
            session.role,
            project_id,
        )
        .await
        .unwrap_or(false);
    if !visible {
        return Err(not_found());
    }

    if doc.status == STATUS_DRAFT {
        return Err(not_found());
    }
    Ok(doc)
}

/// Posted by the review page's native comment form. The document id is in the
/// path; `version` is the draft revision the reader saw, and the optional
/// `quoted_text` names the passage. The server anchors the comment, so no
/// client-side offsets travel.
#[derive(Debug, Deserialize)]
pub struct CommentForm {
    /// CSRF token — verified by the middleware before the handler runs;
    /// accepted here only so the form body parses.
    #[serde(rename = "_csrf", default)]
    pub csrf: String,
    pub version: String,
    #[serde(default)]
    pub quoted_text: String,
    pub body: String,
}

/// Anchor a passage in the draft's text content, in the UTF-16 offsets the
/// REST door's `anchor_start`/`anchor_end` contract uses. A passage the draft
/// does not contain, or none at all, anchors the whole document.
fn anchor_passage(body_html: &str, passage: &str) -> (i32, i32) {
    let text: String = scraper::Html::parse_fragment(body_html)
        .root_element()
        .text()
        .collect();
    let units = |s: &str| i32::try_from(s.encode_utf16().count()).unwrap_or(i32::MAX);
    let passage = passage.trim();
    match text.find(passage).filter(|_| !passage.is_empty()) {
        Some(at) => {
            let start = units(&text[..at]);
            (start, start.saturating_add(units(passage)))
        }
        None => (0, units(&text)),
    }
}

/// Typed failure of [`create_review_comment`], the command shared by the
/// browser form ([`create_comment`]) and the REST door
/// (`POST /app/api/review-documents/{doc_id}/comments`).
#[derive(Debug)]
pub enum ReviewCommentError {
    /// No such review document, it is still a draft, it is outside the
    /// caller's (client-lens) matter scope, the caller can't author (anonymous
    /// or a Clerk), or a nested-route project mismatch. All collapse to a bare
    /// 404 so the door never discloses a document the caller cannot see.
    NotFound,
    /// The body is blank or the anchor range is invalid.
    Invalid(&'static str),
    /// A database read or write failed.
    Db(String),
}

/// Create one anchored comment on a review document and fold it into the
/// matter's privileged conversation log. Shared by both doors so they resolve,
/// scope, and attribute a comment identically.
///
/// Access is **client-lens**: the caller must participate in the document's
/// matter through the client side ([`store::access::ClientPortal::can_see_project_as_client`]) — the same
/// gate the read-only review surface enforces, so a firm-side-only lawyer sees
/// a 404 here exactly as on the portal. `direction` is derived from the
/// caller's role: a client's comment flows inbound, a lawyer/admin comment the
/// client reads flows outbound; a Clerk has no review-comment capability yet
/// and fails closed. `expected_project_id` is the nested browser route's
/// path project (checked against the document's real matter); the REST door,
/// keyed on the document alone, passes `None`.
#[allow(clippy::too_many_arguments)]
pub async fn create_review_comment(
    application_store: &store::application_store::ApplicationStore,
    role: Role,
    person_id: Option<Uuid>,
    doc_id: Uuid,
    expected_project_id: Option<Uuid>,
    anchor_start: i32,
    anchor_end: i32,
    quoted_text: &str,
    body: &str,
) -> Result<store::document_comments::CreatedComment, ReviewCommentError> {
    let doc = store::review_documents::by_id(application_store, doc_id)
        .await
        .map_err(|e| ReviewCommentError::Db(e.to_string()))?
        .ok_or(ReviewCommentError::NotFound)?;
    let notation = store::notations::find_by_id(application_store, doc.notation_id)
        .await
        .map_err(|e| ReviewCommentError::Db(e.to_string()))?
        .ok_or(ReviewCommentError::NotFound)?;
    if let Some(expected) = expected_project_id {
        if notation.project_id != expected {
            return Err(ReviewCommentError::NotFound);
        }
    }
    let visible = crate::client_portal::access()
        .can_see_project_as_client(application_store, person_id, role, notation.project_id)
        .await
        .unwrap_or(false);
    if !visible || doc.status == STATUS_DRAFT {
        return Err(ReviewCommentError::NotFound);
    }
    // A comment must be attributable to a person; an anonymous session can't
    // author one.
    let Some(person_id) = person_id else {
        return Err(ReviewCommentError::NotFound);
    };
    let body = body.trim();
    if body.is_empty() || anchor_end <= anchor_start {
        return Err(ReviewCommentError::Invalid(
            "empty comment or invalid range",
        ));
    }
    let direction = match role {
        Role::Client => store::communications::direction::INBOUND,
        // Clerk has no review-comment route until the separately supervised
        // Clerk capability exists; fail closed even under a test policy.
        Role::Clerk => return Err(ReviewCommentError::NotFound),
        Role::Owner | Role::Admin | Role::Lawyer => store::communications::direction::OUTBOUND,
    };
    store::document_comments::create_with_communication(
        application_store,
        &store::document_comments::NewLinkedComment {
            project_id: notation.project_id,
            review_document_id: doc.id,
            person_id,
            direction,
            anchor_start,
            anchor_end,
            quoted_text: quoted_text.trim(),
            body,
        },
    )
    .await
    .map_err(|e| ReviewCommentError::Db(e.to_string()))
}

/// `POST /app/projects/{project_code}/review/:doc_id/comments` — the native
/// comment form. Creates one anchored comment on the revision the reader saw
/// and redirects back to the thread.
pub async fn create_comment(
    State(application_store): State<store::application_store::ApplicationStore>,
    Path((project_code, doc_id)): Path<(String, Uuid)>,
    OriginalUri(uri): OriginalUri,
    session: Option<Extension<SessionData>>,
    axum::Form(form): axum::Form<CommentForm>,
) -> Response {
    let Some(Extension(session)) = session else {
        return not_found();
    };
    let Some(project_id) = store::projects::id_for_code(&application_store, &project_code).await
    else {
        return not_found();
    };
    let doc = match visible_review_document(&application_store, &session, project_id, doc_id).await
    {
        Ok(doc) => doc,
        Err(response) => return response,
    };
    if form.version != doc.updated_at.to_rfc3339() {
        return (
            StatusCode::CONFLICT,
            "This document changed after you opened it. Reload it, then leave your comment.",
        )
            .into_response();
    }
    let (anchor_start, anchor_end) = anchor_passage(&doc.body_html, &form.quoted_text);

    match create_review_comment(
        &application_store,
        session.role,
        session.person_id,
        doc_id,
        Some(project_id),
        anchor_start,
        anchor_end,
        &form.quoted_text,
        &form.body,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!(
            "{}#comments",
            uri.path().trim_end_matches("/comments")
        ))
        .into_response(),
        Err(ReviewCommentError::NotFound) => not_found(),
        Err(ReviewCommentError::Invalid(msg)) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Err(ReviewCommentError::Db(e)) => {
            tracing::error!(error = %e, "review: create_comment failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
    }
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        webapp::error_pages::not_found_signed_in(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::anchor_passage;

    #[test]
    fn a_found_passage_anchors_in_text_content_and_anything_else_the_whole_draft() {
        let html = "<h1>Will</h1><p>I leave the &amp; house to Ada.</p>";
        assert_eq!(anchor_passage(html, " the & house "), (12, 23));
        assert_eq!(anchor_passage(html, "not in the draft"), (0, 31));
        assert_eq!(anchor_passage(html, ""), (0, 31));
    }
}
