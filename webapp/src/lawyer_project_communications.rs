//! The workbench's firm-internal notes and logged correspondence.
//!
//! The Communications tab groups notes and correspondence from the same firm-visible thread.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::lawyer_project_detail::LawyerDetailView;

/// One Communication on the Project show, as plain display fields — never a
/// `store` type, which does not cross to the wasm client build.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct CommunicationRow {
    pub id: String,
    /// `note`, `email_inbound`, `email_outbound`, or `call` — the wire
    /// shape of `store::communications::channel`.
    pub channel: String,
    /// `inbound`, `outbound`, or `internal`.
    pub direction: String,
    /// The other party as recorded; `None` on a note.
    pub counterparty: Option<String>,
    /// The author's name when a persons row is on file.
    pub author_name: Option<String>,
    pub subject: Option<String>,
    /// The body, truncated to an index entry — the full text stays in the
    /// store.
    pub body: String,
    /// RFC 3339, as the store normalises it.
    pub occurred_at: String,
    #[serde(default)]
    pub meeting_url: Option<String>,
    #[serde(default)]
    pub summary_shared: bool,
    #[serde(default)]
    pub documents: Vec<(String, String)>,
}

/// Project the stored thread into the notes and correspondence shapes. Pure:
/// the caller resolves author names once, so both surfaces read one store
/// query. Notes are the `note` channel only; everything else — every email
/// and call — is correspondence.
#[cfg(feature = "server")]
pub(crate) fn communication_views(
    rows: &[store::communications::Communication],
    documents: &[store::assets::Asset],
    author_names: &std::collections::HashMap<uuid::Uuid, String>,
) -> (Vec<CommunicationRow>, Vec<CommunicationRow>) {
    let by_id: std::collections::HashMap<_, _> =
        documents.iter().map(|doc| (doc.id, doc)).collect();
    let mut by_message = std::collections::HashMap::<&str, Vec<&store::assets::Asset>>::new();
    for doc in documents {
        if let Some(id) = doc.source_message_id.as_deref() {
            by_message.entry(id).or_default().push(doc);
        }
    }
    let summaries: std::collections::HashSet<_> = rows
        .iter()
        .filter(|row| row.channel == store::communications::channel::MEETING_SUMMARY)
        .filter_map(|row| row.source_ref.as_deref())
        .collect();
    let mut notes = Vec::new();
    let mut correspondence = Vec::new();
    for row in rows {
        let primary = row.asset_id.and_then(|id| by_id.get(&id).copied());
        let source = row.source_ref.as_deref().and_then(|s| {
            if let Some(id) = s.strip_prefix("inbox:") {
                return Some(id.to_string());
            }
            s.strip_prefix("eml:")
                .map(store::mail_attachments::eml_provenance_id)
        });
        let linked = source
            .as_deref()
            .and_then(|id| by_message.get(id))
            .into_iter()
            .flatten()
            .copied();
        let documents = primary
            .into_iter()
            .chain(linked.filter(|doc| Some(doc.id) != row.asset_id))
            .map(|doc| {
                (
                    doc.id.to_string(),
                    doc.filename.clone().unwrap_or_else(|| "Document".into()),
                )
            })
            .collect();
        let view = CommunicationRow {
            meeting_url: (row.channel == store::communications::channel::NOTION_MEETING)
                .then(|| row.source_ref.as_deref()?.parse::<uuid::Uuid>().ok())
                .flatten()
                .map(|id| format!("https://www.notion.so/{}", id.simple())),
            summary_shared: summaries.contains(row.id.to_string().as_str()),
            documents,
            id: row.id.to_string(),
            channel: row.channel.clone(),
            direction: row.direction.clone(),
            counterparty: row.counterparty.clone(),
            author_name: row
                .author_person_id
                .and_then(|author| author_names.get(&author).cloned()),
            subject: row.subject.clone(),
            body: if row.channel == store::communications::channel::NOTION_MEETING {
                row.updated_at.to_rfc3339()
            } else {
                excerpt_body(&row.body)
            },
            occurred_at: row.occurred_at.clone(),
        };
        if row.channel == store::communications::channel::NOTE {
            notes.push(view);
        } else {
            correspondence.push(view);
        }
    }
    (notes, correspondence)
}

/// The tab is an index, not a reader: bodies past this cut end on an
/// ellipsis and the full text stays in the store.
#[cfg(feature = "server")]
fn excerpt_body(body: &str) -> String {
    const EXCERPT_CHARS: usize = 2_000;
    if body.chars().count() <= EXCERPT_CHARS {
        return body.to_string();
    }
    let mut excerpt: String = body.chars().take(EXCERPT_CHARS).collect();
    excerpt.push('…');
    excerpt
}

/// The notes section on the Communications tab: the Project's firm-internal notes,
/// oldest first. A note is a firm-internal observation — it never reaches
/// the client view, so the empty state names the verb that writes one rather
/// than apologising.
pub fn notes_tab(view: &LawyerDetailView) -> Element {
    rsx! {
        section {
            class: "lawyer-detail__section detail-notes",
            h2 { "Notes" }
            if view.notes.is_empty() {
                p {
                    class: "nav-muted",
                    "No notes yet. `navigator project communication note` records one; a note is internal and never reaches the client view."
                }
            } else {
                for note in view.notes.iter() {
                    article { class: "detail-note", id: "communication-{note.id}",
                        header { class: "detail-note__meta",
                            span {
                                class: "detail-note__author",
                                "{note.author_name.clone().unwrap_or_else(|| \"Navigator\".to_string())}"
                            }
                            span { class: "detail-note__when", "{note.occurred_at}" }
                        }
                        if let Some(subject) = note.subject.as_ref() {
                            p { class: "detail-note__subject", "{subject}" }
                        }
                        p { class: "detail-note__body", "{note.body}" }
                    }
                }
            }
        }
    }
}

/// How a message reads in the feed's meta line, in plain words (never an icon or colour alone).
fn kind_label(row: &CommunicationRow) -> String {
    match row.channel.as_str() {
        "note" => "Note · internal".into(),
        "email_inbound" => "Email received".into(),
        "email_outbound" => "Email sent".into(),
        "sms_inbound" => "Text received".into(),
        "sms_outbound" => "Text sent".into(),
        "call" => format!("Call · {}", row.direction),
        "notion_meeting" => "Meeting (Notion)".into(),
        other => format!("{} · {}", other.replace('_', " "), row.direction),
    }
}

fn kind_icon(channel: &str) -> &'static str {
    match channel {
        "note" => "form",
        "call" => "clock",
        "notion_meeting" => "users",
        _ => "inbox",
    }
}

/// `2026-10-30T09:00:00Z` as the feed prints it (`Oct 30, 2026`); anything else as stored.
fn when(occurred_at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(occurred_at).map_or_else(
        |_| occurred_at.to_string(),
        |at| at.format("%b %-d, %Y").to_string(),
    )
}

/// The Communications tab (`matterComms`): the note composer, then one feed of every note, email, call and meeting
/// on the matter, newest first. Notes are firm-internal and never reach a client view.
pub fn communications_tab(view: &LawyerDetailView) -> Element {
    let mut feed: Vec<&CommunicationRow> = view
        .notes
        .iter()
        .chain(view.correspondence.iter())
        .collect();
    feed.sort_by(|a, b| b.occurred_at.cmp(&a.occurred_at));
    rsx! {
        section { class: "lawyer-detail__section detail-communications",
            div { class: "filters",
                span { class: "grow small muted", "Every note, email, call and meeting on this matter, newest first." }
                form { method: "post", action: "/app/api/projects/{view.id}/communications/import-meetings", style: "margin:0",
                    input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                    button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Import Notion meetings for {view.code}" }
                }
                a { class: "btn", href: "/app/projects/{view.code}/inbox", "Matter inbox" }
            }
            div { class: "card",
                form { method: "post", action: "/app/projects/{view.code}/communications/note", "aria-label": "Add a note",
                    style: "padding:14px 16px;border-bottom:1px solid var(--rule);display:flex;flex-direction:column;gap:8px",
                    input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                    textarea { class: "nav-note__body field", name: "body", required: true, "aria-label": "Note",
                        placeholder: "Add an internal note (never shown to the client)" }
                    div { style: "display:flex;gap:8px;justify-content:flex-end",
                        span { class: "small muted", style: "margin-right:auto;align-self:center", "Matter Note · internal" }
                        button { class: "nav-btn nav-btn--primary", r#type: "submit", "Add note" }
                    }
                }
                if feed.is_empty() {
                    div { class: "empty",
                        "No communications logged yet. Email logged on this project lands here with or without a call."
                    }
                }
                ul { class: "feed", style: "padding-top:6px",
                    for message in feed {
                        li { class: "detail-communication",
                            span { class: "ic", {crate::redesign::ic(kind_icon(&message.channel))} }
                            div {
                                if message.channel == "note" {
                                    b { "{message.author_name.clone().unwrap_or_else(|| \"Navigator\".to_string())}" }
                                    " added a note"
                                    if let Some(subject) = message.subject.as_ref() { ": {subject}" }
                                } else {
                                    b { "{message.counterparty.clone().or_else(|| message.author_name.clone()).unwrap_or_else(|| \"Navigator\".to_string())}" }
                                    if let Some(subject) = message.subject.as_ref() { " · {subject}" }
                                }
                                if let Some(url) = &message.meeting_url {
                                    div {
                                        a { href: "{url}", rel: "noreferrer", "Open private meeting in Notion" }
                                        " · Source last edited {message.body}"
                                    }
                                    if message.summary_shared {
                                        p { "Summary shared with client" }
                                    } else {
                                        form { method: "post", action: "/app/api/projects/{view.id}/communications/share-summary",
                                            input { r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                                            input { r#type: "hidden", name: "meeting", value: "{message.id}" }
                                            label { class: "nav-field", "Client summary"
                                                textarea { class: "nav-input", name: "summary", required: true }
                                            }
                                            button { class: "nav-btn nav-btn--primary", r#type: "submit", "Share summary with client" }
                                        }
                                    }
                                } else {
                                    p { class: "detail-communication__body", style: "margin:4px 0 0", "{message.body}" }
                                }
                                for (id, name) in &message.documents {
                                    div { a { class: "nav-link", href: "/app/projects/{view.code}/documents/{id}", "{name}" } }
                                }
                                div { class: "meta", "{kind_label(message)} · {when(&message.occurred_at)}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{communications_tab, notes_tab, CommunicationRow};
    use crate::lawyer_project_detail::LawyerDetailView;

    fn note_row(subject: &str) -> CommunicationRow {
        CommunicationRow {
            id: String::new(),
            channel: "note".to_string(),
            direction: "internal".to_string(),
            counterparty: None,
            author_name: Some("Aries Attorney".to_string()),
            subject: Some(subject.to_string()),
            summary_shared: false,
            meeting_url: None,
            documents: vec![],
            body: "The client prefers email; do not call.".to_string(),
            occurred_at: "2026-10-30T12:00:00Z".to_string(),
        }
    }

    #[test]
    fn the_notes_tab_lists_its_notes_with_their_author() {
        let view = LawyerDetailView {
            notes: vec![note_row("Client prefers email")],
            ..LawyerDetailView::default()
        };
        let html = dioxus_ssr::render_element(notes_tab(&view));
        assert!(html.contains("Client prefers email"), "{html}");
        assert!(html.contains("Aries Attorney"), "{html}");
        // A note's body renders, but its row never prints a counterparty
        // direction — it has no other party.
        assert!(!html.contains("with "), "{html}");
    }

    #[test]
    fn the_notes_tab_empty_state_names_the_verb_and_the_exclusion() {
        let view = LawyerDetailView::default();
        let html = dioxus_ssr::render_element(notes_tab(&view));
        assert!(
            html.contains("navigator project communication note"),
            "{html}"
        );
        assert!(html.contains("never reaches the client view"), "{html}");
    }

    #[test]
    fn the_communications_tab_prints_direction_words_and_counterparties() {
        let view = LawyerDetailView {
            correspondence: vec![CommunicationRow {
                id: String::new(),
                channel: "email_inbound".to_string(),
                direction: "inbound".to_string(),
                counterparty: Some("clerk@courts.example".to_string()),
                author_name: None,
                subject: Some("NEF re D.I. 12".to_string()),
                body: "Served today.".to_string(),
                summary_shared: false,
                meeting_url: None,
                documents: vec![("file-id".into(), "Order.pdf".into())],
                occurred_at: "2026-10-30T09:00:00Z".to_string(),
            }],
            ..LawyerDetailView::default()
        };
        let html = dioxus_ssr::render_element(communications_tab(&view));
        assert!(html.contains("Order.pdf</a>"), "{html}");
        assert!(html.contains("Email received · Oct 30, 2026"), "{html}");
        assert!(html.contains("clerk@courts.example"), "{html}");
        assert!(html.contains("NEF re D.I. 12"), "{html}");
    }

    #[test]
    fn meeting_sharing_requires_a_separate_summary_on_the_lawyer_tab() {
        let mut view = LawyerDetailView {
            correspondence: vec![CommunicationRow {
                id: "communication-id".into(),
                subject: Some("Private subject".into()),
                meeting_url: Some("https://notion.example/meeting".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let html = dioxus_ssr::render_element(communications_tab(&view));
        assert!(html.contains("Import Notion meetings"));
        assert!(html.contains("Open private meeting in Notion"));
        assert!(html.contains("Share summary with client"));
        assert!(!html.contains(">Private subject</textarea>"));
        view.correspondence[0].summary_shared = true;
        let html = dioxus_ssr::render_element(communications_tab(&view));
        assert!(html.contains("Summary shared with client"));
        assert!(!html.contains("Share summary with client"));
    }

    /// The prototype's composer: an internal note posted to the matter's own note door.
    #[test]
    fn the_tab_leads_with_the_internal_note_composer() {
        let view = LawyerDetailView {
            code: "acme".into(),
            csrf_token: "token".into(),
            ..LawyerDetailView::default()
        };
        let html = dioxus_ssr::render_element(communications_tab(&view));
        crate::components::assert_forms_accessible(&html, "Communications note composer");
        let start = html
            .find(r#"aria-label="Add a note""#)
            .expect("the composer");
        let form = &html[html[..start].rfind("<form").unwrap()..];
        let form = &form[..form.find("</form>").unwrap()];
        assert!(
            form.contains(r#"action="/app/projects/acme/communications/note""#),
            "{form}"
        );
        assert!(
            form.contains(r#"name="body""#) && form.contains("never shown to the client"),
            "{form}"
        );
        assert!(
            form.contains("Matter Note · internal") && form.contains("Add note"),
            "{form}"
        );
    }

    /// Notes and correspondence read as one feed, newest first, each saying what it was.
    #[test]
    fn notes_and_correspondence_share_one_feed_newest_first() {
        let mut email = note_row("ignored");
        email.channel = "email_outbound".into();
        email.direction = "outbound".into();
        email.counterparty = Some("counsel@example.com".into());
        email.subject = Some("Proposed schedule".into());
        email.occurred_at = "2026-11-02T09:00:00Z".into();
        let view = LawyerDetailView {
            notes: vec![note_row("Client prefers email")],
            correspondence: vec![email],
            ..LawyerDetailView::default()
        };
        let html = dioxus_ssr::render_element(communications_tab(&view));
        let sent = html.find("Email sent · Nov 2, 2026").expect("the email");
        let note = html
            .find("Note · internal · Oct 30, 2026")
            .expect("the note");
        assert!(sent < note, "newest first: {html}");
        assert!(
            html.contains("<b>Aries Attorney</b> added a note: Client prefers email"),
            "{html}"
        );
        assert!(
            html.contains("<b>counsel@example.com</b> · Proposed schedule"),
            "{html}"
        );
    }

    #[test]
    fn the_communications_tab_empty_state_says_emails_need_no_call() {
        let view = LawyerDetailView::default();
        let html = dioxus_ssr::render_element(communications_tab(&view));
        assert!(html.contains("with or without a call"), "{html}");
    }
}
