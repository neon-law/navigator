use dioxus::prelude::*;

use crate::components::{CitationRect, Field};
use crate::project_document_detail::{
    PDFJS_MODULE_HREF, PDFJS_WORKER_HREF, PDF_VIEWER_SCRIPT_HREF,
};

#[derive(Clone, PartialEq)]
pub struct ReviewRow {
    pub reference: String,
    pub sentence: String,
    pub status: String,
    pub pin: String,
    pub note: String,
}

#[derive(Clone, PartialEq)]
pub struct SourcePage {
    pub name: String,
    pub href: String,
    pub number: u32,
    pub excerpt: String,
    pub rectangles: Vec<CitationRect>,
}

#[derive(Clone, PartialEq)]
pub struct ReviewPage {
    pub notation: String,
    pub title: String,
    pub rows: Vec<ReviewRow>,
    pub selected: usize,
    pub source: Option<SourcePage>,
    pub csrf: String,
}

#[component]
fn ReviewBody(view: ReviewPage) -> Element {
    let base = format!("/app/lawyer/notations/{}/cite-check", view.notation);
    rsx! {
        main { class: "nav-theme portal-detail",
            h1 { "Check record citations" }
            p { "{view.title} · " a { href: "/app/lawyer/notations/{view.notation}/review", "Notation review" } }
            if view.rows.is_empty() {
                p { "No record citations found in this Draft." }
            } else {
                nav { aria_label: "Record citations",
                    ol {
                        for (index, row) in view.rows.iter().enumerate() {
                            li {
                                a { href: "{base}?citation={index}",
                                    aria_current: (index == view.selected).then_some("true"),
                                    "{row.reference}"
                                }
                                " · " span { "{row.status}" }
                            }
                        }
                    }
                }
            }
            if let Some(row) = view.rows.get(view.selected) {
                div { class: "nav-cite-check",
                    section { class: "nav-cite-check__side nav-cite-check__side--draft",
                        h2 { "Draft passage" }
                        p { "{row.sentence}" }
                        form { action: "{base}", method: "post", aria_label: "Record citation review",
                            input { r#type: "hidden", name: "_csrf", value: "{view.csrf}" }
                            input { r#type: "hidden", name: "citation", value: "{view.selected}" }
                            input { r#type: "hidden", name: "pin", value: "{row.pin}" }
                            {Field::textarea("Review note", "note", row.note.clone(), 3).maxlength(2_000).render()}
                            if view.source.is_some() {
                                button { class: "nav-btn nav-btn--primary", r#type: "submit", name: "decision", value: "ok", "OK" }
                            }
                            button { class: "nav-btn nav-btn--secondary", r#type: "submit", name: "decision", value: "problem", "Problem" }
                        }
                    }
                    section { class: "nav-cite-check__side nav-cite-check__side--source",
                        h2 { "Cited record" }
                        if let Some(source) = &view.source {
                            Source { source: source.clone() }
                        } else {
                            p { "The filed PDF or cited passage could not be verified. Review this citation manually." }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Source(source: SourcePage) -> Element {
    let rects =
        serde_json::to_string(&source.rectangles).expect("invariant: rectangles hold only numbers");
    rsx! {
        p { "{source.name} · Page {source.number} · " a { href: "{source.href}", "Open original PDF" } }
        if !source.excerpt.is_empty() {
            pre { "{source.excerpt}" }
        }
        div {
            class: "pdf-viewer",
            "data-pdf-src": "{source.href}",
            "data-pdf-page": "{source.number}",
            "data-pdf-rectangles": "{rects}",
            "data-pdf-module": PDFJS_MODULE_HREF,
            "data-pdf-worker": PDFJS_WORKER_HREF,
            aria_label: "Cited page",
            p { class: "pdf-viewer__status", "The cited page draws here." }
        }
    }
}

#[cfg(feature = "server")]
#[must_use]
pub fn render(view: ReviewPage) -> String {
    let body = dioxus_ssr::render_element(rsx! { ReviewBody { view } });
    let theme = crate::components::THEME_STYLESHEET_HREF;
    format!("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Check record citations</title><link rel=\"stylesheet\" href=\"{theme}\"><script src=\"{PDF_VIEWER_SCRIPT_HREF}\" defer></script></head><body>{body}</body></html>")
}
