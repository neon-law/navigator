//! `/notations/{slug}/pdf` — a published notation as a PDF, in the frame its
//! template declares and on the letterhead of the Brand serving the page.
//!
//! `GET` returns the template itself: every placeholder left open, washed
//! yellow, so a reader can print or forward the form. `POST` carries the
//! show page's questionnaire answers and returns the document filled in,
//! each answer bold. The answers come from the reader's own browser; they
//! travel in the request body, never the URL, and nothing is stored.
//!
//! The fill is the one the CLI render uses: choice keys print as their
//! labels, record answers fill `{{code.name}}`, unanswered Signer Boxes print
//! as signing rules, and the frame follows the template's `output:`, else
//! its `kind:` default. A `pleading` or `form` profile needs a matter's
//! caption or a pinned government blank, which a public page has neither of,
//! so those print in the plain frame.
//!
//! The download is for signed-in readers only: the show page offers it only
//! when the request carries a session, and a request without one is sent to
//! sign in and returned to the show page.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Form, Router};

use crate::session::SessionData;
use webapp::notation_preview::PreviewDoc;

/// The download beside each show page at [`crate::dioxus_app::NOTATION_PREVIEW_PATH`].
pub const NOTATION_PDF_PATH: &str = "/notations/{slug}/pdf";

/// The longest answer one field may carry into a public render.
const MAX_ANSWER_CHARS: usize = 20_000;

/// The body of `source` — a composed template, frontmatter included — with
/// `answers` filled in, as the Markdown the PDF frame typesets.
/// `firm_legal_name` binds `{{firm.legal_name}}` unless an answer already does.
#[must_use]
pub fn filled_body(
    source: &str,
    answers: &BTreeMap<String, String>,
    firm_legal_name: Option<&str>,
) -> String {
    let frontmatter = rules::frontmatter::extract(source).unwrap_or_default();
    let mut context = answers.clone();
    for (code, value) in answers {
        // A Person, Entity, or Project answer is the record's name.
        if code
            .split_once("__")
            .is_some_and(|(kind, _)| matches!(kind, "person" | "entity" | "project"))
        {
            context.insert(format!("{code}.name"), value.clone());
        }
    }
    if let Some(name) = firm_legal_name {
        context
            .entry("firm.legal_name".to_string())
            .or_insert_with(|| name.to_string());
    }
    let boxes = rules::signer_boxes(frontmatter).unwrap_or_default();
    let display = forms::notation::with_signer_boxes(
        &views::notation::display_answers(source, &context),
        boxes.iter().map(String::as_str),
    );
    word::paper::mark_signing_lines(&forms::notation::fill_with_display(
        source, &context, &display,
    ))
}

/// The frame `source` declares: its `output:`, else its `kind:` default,
/// else plain. A profile that needs a matter or a pinned blank is plain.
#[must_use]
pub fn frame(source: &str) -> pdf::OutputFormat {
    let field = |key: &str| {
        rules::frontmatter::extract(source)
            .and_then(|fm| rules::frontmatter::field(fm, key))
            .filter(|v| !v.is_empty())
    };
    field("output")
        .or_else(|| {
            field("kind")
                .as_deref()
                .and_then(rules::Kind::parse)
                .map(|kind| kind.default_output().to_string())
        })
        .and_then(|profile| pdf::OutputFormat::parse(&profile))
        .unwrap_or_default()
}

/// [`filled_body`] typeset in its [`frame`] on `letterhead`.
///
/// # Errors
/// When the Typst compile fails.
pub fn render(
    source: &str,
    answers: &BTreeMap<String, String>,
    letterhead: &pdf::Letterhead,
    firm_legal_name: Option<&str>,
) -> Result<Vec<u8>, pdf::PdfError> {
    // A memo is the Firm's analysis for its client (LAW-224).
    let privileged = rules::frontmatter::extract(source)
        .and_then(|fm| rules::frontmatter::field(fm, "kind"))
        .as_deref()
        == Some("memo");
    pdf::render_document_with_options(
        &filled_body(source, answers, firm_legal_name),
        frame(source),
        letterhead,
        &pdf::RenderOptions {
            privileged,
            ..pdf::RenderOptions::default()
        },
    )
}

/// The download routes for `docs`, the same documents the show pages serve.
pub fn router(docs: Vec<PreviewDoc>) -> Router {
    Router::new()
        .route(NOTATION_PDF_PATH, get(blank).post(filled))
        .with_state(Arc::new(docs))
}

async fn blank(
    State(docs): State<Arc<Vec<PreviewDoc>>>,
    Path(slug): Path<String>,
    session: Option<Extension<SessionData>>,
) -> Response {
    if session.is_none() {
        return sign_in(&slug);
    }
    download(&docs, &slug, Vec::new()).await
}

async fn filled(
    State(docs): State<Arc<Vec<PreviewDoc>>>,
    Path(slug): Path<String>,
    session: Option<Extension<SessionData>>,
    Form(answers): Form<Vec<(String, String)>>,
) -> Response {
    if session.is_none() {
        return sign_in(&slug);
    }
    download(&docs, &slug, answers).await
}

/// Send an anonymous reader to sign in, returning to the show page.
fn sign_in(slug: &str) -> Response {
    let show_page = format!("/notations/{slug}");
    Redirect::to(&format!(
        "/auth/login?return_to={}",
        crate::policy::percent_encode_path(&show_page)
    ))
    .into_response()
}

/// Render `slug` with the answers its questionnaire declares, on the
/// letterhead of the Brand this request is served under. An unknown slug
/// 404s; a field the questionnaire does not declare is ignored.
async fn download(docs: &[PreviewDoc], slug: &str, answers: Vec<(String, String)>) -> Response {
    let letterhead = views::brand::letterhead(views::brand::brand_key());
    download_on(letterhead, docs, slug, answers).await
}

async fn download_on(
    letterhead: Result<pdf::Letterhead, pdf::format::InvalidHost>,
    docs: &[PreviewDoc],
    slug: &str,
    answers: Vec<(String, String)>,
) -> Response {
    let Some(doc) = docs.iter().find(|doc| doc.slug == slug) else {
        return (StatusCode::NOT_FOUND, webapp::error_pages::not_found()).into_response();
    };
    let answers: BTreeMap<String, String> = answers
        .into_iter()
        .filter(|(code, value)| {
            !value.trim().is_empty()
                && value.chars().count() <= MAX_ANSWER_CHARS
                && doc.demo_questions.iter().any(|q| q.code == *code)
        })
        .collect();
    let Ok(letterhead) = letterhead else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let firm_legal_name = doc
        .firm_legal_name
        .clone()
        .or_else(|| Some(letterhead.entity.clone()).filter(|name| !name.trim().is_empty()));
    let source = doc.source.clone();
    let rendered = tokio::task::spawn_blocking(move || {
        render(&source, &answers, &letterhead, firm_legal_name.as_deref())
    })
    .await;
    rendered_response(slug, rendered)
}

/// The attachment, or a refusal that logs why the render produced none.
fn rendered_response(
    slug: &str,
    rendered: Result<Result<Vec<u8>, pdf::PdfError>, tokio::task::JoinError>,
) -> Response {
    match rendered {
        Ok(Ok(bytes)) => (
            [
                (header::CONTENT_TYPE, "application/pdf".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{slug}.pdf\""),
                ),
                (header::CACHE_CONTROL, "no-store".to_string()),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(error)) => {
            tracing::error!(template_slug = %slug, error = %error, "notation PDF render failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(error) => {
            tracing::error!(template_slug = %slug, error = %error, "notation PDF render panicked");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt as _;

    const NDA: &str = include_str!("../../templates/notations/neon_law/mutual_nda.md");

    fn nda() -> PreviewDoc {
        crate::notation_preview_doc::from_markdown("mutual-nda", "", NDA)
    }

    async fn send(request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        send_as(
            Some(SessionData::fresh("reader", store::persons::Role::Client)),
            request,
        )
        .await
    }

    async fn send_as(
        session: Option<SessionData>,
        mut request: Request<Body>,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        if let Some(session) = session {
            request.extensions_mut().insert(session);
        }
        let response = router(vec![nda()])
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, headers, body.to_vec())
    }

    #[tokio::test]
    async fn get_and_post_download_the_notation_as_a_pdf() {
        for request in [
            Request::get("/notations/mutual-nda/pdf").body(Body::empty()),
            Request::post("/notations/mutual-nda/pdf")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("entity__company=Acme+LLC")),
        ] {
            let (status, headers, body) = send(request.expect("request")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
            assert_eq!(
                headers[header::CONTENT_DISPOSITION],
                "attachment; filename=\"mutual-nda.pdf\""
            );
            assert!(body.starts_with(b"%PDF"));
        }
    }

    #[tokio::test]
    async fn an_anonymous_reader_is_sent_to_sign_in_and_back() {
        for request in [
            Request::get("/notations/mutual-nda/pdf").body(Body::empty()),
            Request::post("/notations/mutual-nda/pdf")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("entity__company=Acme+LLC")),
        ] {
            let (status, headers, body) = send_as(None, request.expect("request")).await;
            assert_eq!(status, StatusCode::SEE_OTHER);
            assert_eq!(
                headers[header::LOCATION],
                "/auth/login?return_to=/notations/mutual-nda"
            );
            assert!(!body.starts_with(b"%PDF"));
        }
    }

    /// A failed or stopped render is a server error, never a broken file.
    #[tokio::test]
    async fn a_render_without_a_pdf_is_a_server_error() {
        let stopped = tokio::spawn(std::future::pending::<Result<Vec<u8>, pdf::PdfError>>());
        stopped.abort();
        let failed = Err(pdf::PdfError::Compile("synthetic".into()));
        for rendered in [Ok(failed), stopped.await] {
            let response = super::rendered_response("synthetic", rendered);
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert!(!response.headers().contains_key("content-disposition"));
        }
    }

    /// A Brand with no usable host prints no letter at all.
    #[tokio::test]
    async fn a_brand_without_a_letterhead_downloads_nothing() {
        let unframed = pdf::Letterhead::from_brand("Synthetic Firm", "not a host", "", "");
        assert!(unframed.is_err());
        let response = download_on(unframed, &[nda()], "mutual-nda", Vec::new()).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn an_unknown_slug_is_not_found() {
        let (status, _, _) = send(
            Request::get("/notations/no-such-notation/pdf")
                .body(Body::empty())
                .expect("request"),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn the_blank_template_keeps_every_placeholder_open() {
        let body = filled_body(&nda().source, &BTreeMap::new(), None);
        assert!(body.contains("{{entity__company.name}}"), "{body}");
        assert!(body.contains("{{custom_text__business_purpose}}"), "{body}");
    }

    #[test]
    fn answers_fill_records_schedules_and_bold_each_fact() {
        let answers = BTreeMap::from([
            ("entity__company".to_string(), "Acme LLC".to_string()),
            (
                "entity__other_party".to_string(),
                "Widget Works".to_string(),
            ),
            (
                "people__notices".to_string(),
                r#"[{"name":"Ada","email":"ada@example.com"}]"#.to_string(),
            ),
        ]);
        let body = filled_body(&nda().source, &answers, None);
        assert!(
            body.contains("**Acme LLC** and **Widget Works** enter this agreement"),
            "{body}"
        );
        assert!(body.contains("Ada (ada@example.com)"), "{body}");
        assert!(!body.contains("{{entity__company.name}}"), "{body}");
    }

    #[test]
    fn the_frame_follows_the_template_and_a_letter_wears_the_brand_letterhead() {
        let letter = "---\nkind: letter\ntitle: Note\n---\n\nDear {{person__client}},\n";
        assert!(matches!(frame(letter), pdf::OutputFormat::Letter(_)));
        assert_eq!(frame(NDA), pdf::OutputFormat::Contract);
        let letterhead =
            views::brand::letterhead(views::brand::BrandKey::Neon).expect("letterhead");
        assert_eq!(letterhead.mark, pdf::LetterheadMark::Compiled);
        let answers = BTreeMap::from([("person__client".to_string(), "Ada".to_string())]);
        let pdf = render(letter, &answers, &letterhead, None).expect("render");
        assert!(pdf.starts_with(b"%PDF"));
    }
}
