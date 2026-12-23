//! Counsel's review of the record citations in one pinned Notation Draft.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use axum::{
    extract::{Form, Path, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Extension,
};
use pdf::passage::RecordPosition;
use serde::{Deserialize, Serialize};
use store::{assets::Asset, notation_events, notations::Notation};
use uuid::Uuid;
use views::record_citation::{CitationParser, LineSpan, RecordCitation, RecordRef};
use webapp::record_citation_review::{ReviewPage, ReviewRow, SourcePage};

use crate::{admin::AdminState, session::SessionData};

const REVIEW_KIND: &str = "record_citation_review";
static PARSER: LazyLock<Option<CitationParser>> = LazyLock::new(|| CitationParser::compile().ok());

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Ok,
    Problem,
}

impl Decision {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Problem => "Problem",
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Review {
    pin: String,
    decision: Decision,
    note: String,
}

#[derive(Default, Deserialize)]
struct DraftSources {
    #[serde(default)]
    record_sources: BTreeMap<String, Uuid>,
}

#[derive(Default, Deserialize)]
pub(crate) struct Selection {
    citation: Option<usize>,
}

#[derive(Deserialize)]
pub(crate) struct MarkInput {
    citation: usize,
    pin: String,
    decision: Decision,
    note: String,
}

struct DraftReview {
    notation: Notation,
    project_code: String,
    body: String,
    citations: Vec<RecordCitation>,
    assets: HashMap<Uuid, Asset>,
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

fn unavailable(error: impl std::fmt::Display) -> Response {
    tracing::warn!(error = %error, "record citation review unavailable");
    StatusCode::SERVICE_UNAVAILABLE.into_response()
}

async fn load_draft(
    state: &AdminState,
    notation_id: Uuid,
    session: &SessionData,
) -> Result<DraftReview, Response> {
    let notation = crate::retainer_walk::review_notation(state, notation_id, session).await?;
    let db = &state.application_store;
    let project = store::projects::find_by_id(db, notation.project_id)
        .await
        .map_err(unavailable)?
        .ok_or_else(not_found)?;
    let draft = store::notations::pinned_body(db, &state.storage, &notation)
        .await
        .map_err(|_| StatusCode::CONFLICT.into_response())?;
    let (frontmatter, text) = rules::frontmatter::split(&draft).unwrap_or(("", &draft));
    let sources: DraftSources = rules::deserialize_frontmatter(frontmatter).unwrap_or_default();
    let answers = workflows::notation_session::render_answer_projection(
        db,
        Some(&state.storage),
        notation.id,
    )
    .await
    .map_err(|_| StatusCode::CONFLICT.into_response())?;
    let values = answers.confirmed_primitive_values();
    let labels = views::notation::display_answers(&draft, &values);
    let body = views::notation::fill_with_display(text, &values, &labels);
    let assets: HashMap<_, _> = store::assets::for_project(db, project.id)
        .await
        .map_err(unavailable)?
        .into_iter()
        .filter(is_pdf)
        .map(|asset| (asset.id, asset))
        .collect();
    let aliases = aliases(&assets, sources.record_sources);
    let parser = PARSER
        .as_ref()
        .ok_or_else(|| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
    let citations = parser.parse(&body, &aliases);
    Ok(DraftReview {
        notation,
        project_code: project.code,
        body,
        citations,
        assets,
    })
}

fn is_pdf(asset: &Asset) -> bool {
    let content_type = asset
        .content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    content_type.eq_ignore_ascii_case("application/pdf")
        || (content_type.eq_ignore_ascii_case("application/octet-stream")
            && asset
                .filename
                .as_deref()
                .is_some_and(|name| name.to_ascii_lowercase().ends_with(".pdf")))
}

fn aliases(
    assets: &HashMap<Uuid, Asset>,
    authored: BTreeMap<String, Uuid>,
) -> HashMap<String, String> {
    let mut names = HashMap::<String, Option<Uuid>>::new();
    for asset in assets.values() {
        let filenames = asset
            .filename
            .as_deref()
            .and_then(|name| std::path::Path::new(name).file_stem()?.to_str());
        for alias in [asset.slug.as_deref(), filenames].into_iter().flatten() {
            let alias = alias.trim().to_ascii_lowercase();
            let spaced = alias.replace(['-', '_'], " ");
            for key in [alias, spaced] {
                names
                    .entry(key)
                    .and_modify(|id| {
                        if *id != Some(asset.id) {
                            *id = None;
                        }
                    })
                    .or_insert(Some(asset.id));
            }
        }
    }
    for (name, id) in authored {
        names.insert(
            name.trim().to_ascii_lowercase(),
            assets.contains_key(&id).then_some(id),
        );
    }
    names
        .into_iter()
        .filter_map(|(label, id)| Some((label, id?.to_string())))
        .collect()
}

fn page_position(page: u32, lines: Option<LineSpan>) -> RecordPosition {
    lines.map_or(RecordPosition::Page(page), |line| RecordPosition::Lines {
        page,
        first: line.first,
        last: line.last.unwrap_or(line.first),
    })
}

fn position_at(citations: &[RecordCitation], index: usize) -> Option<RecordPosition> {
    let citation = citations.get(index)?;
    match citation.reference {
        RecordRef::Page { page, lines, .. }
        | RecordRef::Shorthand {
            page: Some(page),
            lines,
            ..
        } => Some(page_position(page, lines)),
        RecordRef::ExhibitPage { page, .. } => Some(RecordPosition::Page(page?)),
        RecordRef::Paragraph {
            paragraph, through, ..
        } => Some(RecordPosition::Paragraphs {
            first: paragraph,
            last: through.unwrap_or(paragraph),
        }),
        RecordRef::Shorthand { page: None, .. } => {
            let predecessor = citations[..index].iter().rposition(|previous| {
                previous.resolved == citation.resolved
                    && !matches!(previous.reference, RecordRef::Shorthand { page: None, .. })
            })?;
            position_at(citations, predecessor)
        }
    }
}

impl DraftReview {
    fn asset(&self, citation: &RecordCitation) -> Option<&Asset> {
        self.assets
            .get(&citation.resolved.as_deref()?.parse().ok()?)
    }

    fn pin(&self, index: usize, revision: &str) -> Option<String> {
        let citation = self.citations.get(index)?;
        let document = self.asset(citation);
        let payload = format!(
            "{revision}\n{}\n{}\n{}\n{}",
            citation.span.start,
            citation.span.end,
            document.map_or_else(String::new, |doc| doc.id.to_string()),
            document.map_or("", |doc| doc.sha256_hex.as_str()),
        );
        Some(store::documents::sha256_hex(payload.as_bytes()))
    }

    fn revision(&self) -> String {
        store::documents::sha256_hex(self.body.as_bytes())
    }

    async fn source(&self, state: &AdminState, index: usize) -> Option<SourcePage> {
        let citation = self.citations.get(index)?;
        let asset = self.asset(citation)?;
        let position = position_at(&self.citations, index)?;
        let bytes = state.storage.get(&asset.storage_key).await.ok()?.bytes;
        if store::documents::sha256_hex(&bytes) != asset.sha256_hex {
            return None;
        }
        let passage =
            tokio::task::spawn_blocking(move || pdf::passage::record_passage(&bytes, position))
                .await
                .ok()?
                .ok()??;
        let id = asset.id.to_string();
        let path = format!(
            "/app/projects/{}/documents/{id}/download",
            self.project_code
        );
        let href = state.sessions.document_link_signer().href(
            &path,
            &self.project_code,
            &id,
            &asset.sha256_hex,
            webapp::document_link::now_unix(),
            "",
        );
        Some(SourcePage {
            name: asset
                .filename
                .clone()
                .unwrap_or_else(|| "Cited PDF".to_owned()),
            href,
            number: passage.page,
            excerpt: passage.excerpt,
            rectangles: passage
                .rectangles
                .into_iter()
                .map(|rect| webapp::components::CitationRect {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                })
                .collect(),
        })
    }
}

async fn recorded(
    state: &AdminState,
    draft: &DraftReview,
) -> Result<BTreeMap<String, Review>, Response> {
    let events = notation_events::for_notation(&state.application_store, draft.notation.id)
        .await
        .map_err(unavailable)?;
    Ok(events
        .into_iter()
        .filter(|event| {
            event.machine_kind == REVIEW_KIND
                && event.template_version_id == draft.notation.template_id
        })
        .filter_map(|event| {
            let review: Review = serde_json::from_str(event.payload.as_deref()?).ok()?;
            Some((review.pin.clone(), review))
        })
        .collect())
}

pub(crate) async fn get(
    State(state): State<AdminState>,
    Path(notation): Path<Uuid>,
    Query(query): Query<Selection>,
    session: Option<Extension<SessionData>>,
) -> Result<Response, Response> {
    let Some(session) = session.as_deref() else {
        return Err(not_found());
    };
    let draft = load_draft(&state, notation, session).await?;
    let marks = recorded(&state, &draft).await?;
    let revision = draft.revision();
    let selected = query.citation.unwrap_or_default();
    let rows: Vec<_> = draft
        .citations
        .iter()
        .enumerate()
        .map(|(index, citation)| {
            let pin = draft.pin(index, &revision).unwrap_or_default();
            let mark = marks.get(&pin);
            ReviewRow {
                reference: citation.text.clone(),
                sentence: citation.sentence.clone(),
                status: mark.map_or_else(
                    || {
                        if citation.resolved.is_some() {
                            "Review".into()
                        } else {
                            "Unresolved".into()
                        }
                    },
                    |mark| mark.decision.label().into(),
                ),
                pin,
                note: mark.map_or_else(String::new, |mark| mark.note.clone()),
            }
        })
        .collect();
    let source = draft.source(&state, selected).await;
    let view = ReviewPage {
        notation: notation.to_string(),
        title: draft.project_code,
        rows,
        selected,
        source,
        csrf: session.csrf_token.clone(),
    };
    let markup = webapp::record_citation_review::render(view);
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Html(markup)).into_response())
}

pub(crate) async fn mark(
    State(state): State<AdminState>,
    Path(notation): Path<Uuid>,
    session: Option<Extension<SessionData>>,
    Form(input): Form<MarkInput>,
) -> Result<Response, Response> {
    let Some(session) = session.as_deref() else {
        return Err(not_found());
    };
    let actor = session.person_id.ok_or_else(not_found)?;
    let draft = load_draft(&state, notation, session).await?;
    let pin = draft
        .pin(input.citation, &draft.revision())
        .ok_or_else(not_found)?;
    if pin != input.pin {
        return Err((
            StatusCode::CONFLICT,
            "The Draft or citation source changed. Reload the review.",
        )
            .into_response());
    }
    if input.note.chars().count() > 2_000
        || (input.decision == Decision::Ok && draft.source(&state, input.citation).await.is_none())
    {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "A verified source is required for OK. Keep notes within 2,000 characters.",
        )
            .into_response());
    }
    let previous = recorded(&state, &draft).await?.remove(&pin);
    let note = input.note.trim();
    if !previous
        .as_ref()
        .is_some_and(|prior| prior.decision == input.decision && prior.note == note)
    {
        let review = Review {
            pin,
            decision: input.decision,
            note: note.to_owned(),
        };
        notation_events::append_event(
            &state.application_store,
            notation_events::TransitionRecord {
                notation_id: notation,
                acting_person_id: Some(actor),
                machine_kind: REVIEW_KIND,
                from_state: previous
                    .as_ref()
                    .map_or("Unreviewed", |mark| mark.decision.label()),
                to_state: input.decision.label(),
                condition: "citation_review_recorded",
                payload_json: Some(serde_json::to_string(&review).map_err(unavailable)?),
                recorded_at: &chrono::Utc::now().to_rfc3339(),
            },
        )
        .await
        .map_err(unavailable)?;
    }
    Ok(Redirect::to(&format!(
        "/app/lawyer/notations/{notation}/cite-check?citation={}",
        input.citation
    ))
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unavailable_store_answers_503() {
        assert_eq!(
            unavailable("synthetic store refusal").status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(not_found().status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn record_positions_keep_shorthand_on_its_predecessor_and_preserve_precise_coordinates() {
        let parser = CitationParser::compile().unwrap();
        let aliases = HashMap::from([
            ("complaint".into(), "synthetic-complaint".into()),
            ("exhibit a".into(), "synthetic-exhibit".into()),
            ("roe declaration".into(), "synthetic-declaration".into()),
        ]);
        let cites = parser.parse(
            "Ibid. cannot stand alone. Complaint at 4:12–19. Ibid. repeats that passage. Id. at 5:2.",
            &aliases,
        );
        assert_eq!(position_at(&cites, 0), None);
        let lines = RecordPosition::Lines {
            page: 4,
            first: 12,
            last: 19,
        };
        assert_eq!(position_at(&cites, 1), Some(lines));
        assert_eq!(position_at(&cites, 2), Some(lines));
        assert_eq!(
            position_at(&cites, 3),
            Some(RecordPosition::Lines {
                page: 5,
                first: 2,
                last: 2
            }),
        );

        let cite = parser.parse("The agreement is Exhibit A at 3.", &aliases);
        assert_eq!(position_at(&cite, 0), Some(RecordPosition::Page(3)));
        let cite = parser.parse("Roe Declaration ¶ 6 recounts this.", &aliases);
        assert_eq!(
            position_at(&cite, 0),
            Some(RecordPosition::Paragraphs { first: 6, last: 6 }),
        );
    }

    /// A generic upload counts as a citable PDF only by its file name.
    #[test]
    fn a_generic_upload_is_a_pdf_only_when_its_name_says_so() {
        let asset = |content_type: &str, filename: Option<&str>| -> Asset {
            serde_json::from_value(serde_json::json!({
                "id": Uuid::now_v7(), "storage_key": "assets/test", "byte_size": 1,
                "sha256_hex": "00", "visibility": "internal", "content_type": content_type, "filename": filename,
                "inserted_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z",
            }))
            .unwrap()
        };
        assert!(is_pdf(&asset("Application/PDF; charset=binary", None)));
        assert!(is_pdf(&asset(
            "application/octet-stream",
            Some("Exhibit.PDF")
        )));
        assert!(!is_pdf(&asset(
            "application/octet-stream",
            Some("notes.txt")
        )));
        assert!(!is_pdf(&asset("application/octet-stream", None)));
        assert!(!is_pdf(&asset("text/plain", Some("notes.pdf"))));
    }

    /// A name two documents share resolves to neither, unless the author pins it.
    #[test]
    fn an_ambiguous_document_name_resolves_only_when_the_author_pins_it() {
        let asset = |slug: &str| -> Asset {
            serde_json::from_value(serde_json::json!({
                "id": Uuid::now_v7(), "storage_key": "assets/test", "byte_size": 1,
                "sha256_hex": "00", "visibility": "internal", "content_type": "application/pdf",
                "slug": slug, "filename": "shared-exhibit.pdf",
                "inserted_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z",
            }))
            .unwrap()
        };
        let (first, second) = (asset("exhibit-a"), asset("exhibit-b"));
        let pinned = first.id;
        let assets = HashMap::from([(first.id, first), (second.id, second)]);
        let names = aliases(&assets, BTreeMap::new());
        assert_eq!(names.get("exhibit a"), Some(&pinned.to_string()));
        assert!(!names.contains_key("shared-exhibit"));
        let names = aliases(&assets, BTreeMap::from([("Shared-Exhibit".into(), pinned)]));
        assert_eq!(names.get("shared-exhibit"), Some(&pinned.to_string()));
    }
}
