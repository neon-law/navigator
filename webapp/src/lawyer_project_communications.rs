//! The workbench's firm-internal notes and logged correspondence.
//!
//! The Communications tab lists notes and correspondence from the same firm-visible thread as a mail client's
//! inbox does: one line each, newest first, a page at a time; a line opens the whole entry in a reading dialog.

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
    /// The body, cut at [`READER_CHARS`] — the full text stays in the store.
    pub body: String,
    /// RFC 3339, as the store normalises it.
    pub occurred_at: String,
    #[serde(default)]
    pub meeting_url: Option<String>,
    #[serde(default)]
    pub summary_shared: bool,
    #[serde(default)]
    pub documents: Vec<(String, String)>,
    /// The Inbox Conversation this was filed from, when it was.
    #[serde(default)]
    pub thread: Option<String>,
    /// This entry's place among the thread's filed messages, oldest first,
    /// and how many there are; absent for a thread of one.
    #[serde(default)]
    pub thread_place: Option<(usize, usize)>,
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
    threads: &std::collections::HashMap<uuid::Uuid, uuid::Uuid>,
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
            thread: threads.get(&row.id).map(uuid::Uuid::to_string),
            thread_place: None,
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

/// The reading dialog shows a body up to this many characters; a longer one ends on an ellipsis and the full
/// text stays in the store. Only one page of entries crosses to the browser.
pub const READER_CHARS: usize = 20_000;

#[cfg(feature = "server")]
fn excerpt_body(body: &str) -> String {
    if body.chars().count() <= READER_CHARS {
        return body.to_string();
    }
    let mut excerpt: String = body.chars().take(READER_CHARS).collect();
    excerpt.push('…');
    excerpt
}

/// Entries on one page of the Communications list.
pub const PER_PAGE: u64 = 25;

/// Keep each filed thread together at its newest message's place in the feed.
fn group_threads(feed: &[&CommunicationRow]) -> Vec<CommunicationRow> {
    let mut threads = std::collections::HashMap::<&str, Vec<&CommunicationRow>>::new();
    for row in feed {
        if let Some(thread) = row.thread.as_deref() {
            threads.entry(thread).or_default().push(row);
        }
    }
    let mut grouped = Vec::with_capacity(feed.len());
    for row in feed {
        let Some(thread) = row.thread.as_deref() else {
            grouped.push((*row).clone());
            continue;
        };
        let messages = threads.remove(thread).unwrap_or_default();
        let total = messages.len();
        grouped.extend(
            messages
                .into_iter()
                .enumerate()
                .map(|(index, message)| CommunicationRow {
                    thread_place: (total > 1).then_some((total - index, total)),
                    ..message.clone()
                }),
        );
    }
    grouped
}

/// Every note and piece of correspondence newest first, with a filed thread's messages kept together, cut to the
/// page `requested_offset` lands on:
/// `(that page's entries, the snapped offset, how many entries there are in all)`.
#[must_use]
pub fn feed_page(
    notes: &[CommunicationRow],
    correspondence: &[CommunicationRow],
    requested_offset: u64,
) -> (Vec<CommunicationRow>, u64, u64) {
    let mut feed: Vec<&CommunicationRow> = notes.iter().chain(correspondence).collect();
    feed.sort_by(|a, b| b.occurred_at.cmp(&a.occurred_at));
    let total = u64::try_from(feed.len()).unwrap_or(u64::MAX);
    let (offset, _, _) = crate::components::pagination::position(requested_offset, PER_PAGE, total);
    let page = group_threads(&feed)
        .into_iter()
        .skip(usize::try_from(offset).unwrap_or(usize::MAX))
        .take(usize::try_from(PER_PAGE).unwrap_or(usize::MAX))
        .collect();
    (page, offset, total)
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

/// `2026-10-30T09:00:00Z` as the reading dialog prints it (`Oct 30, 2026`); anything else as stored.
fn when(occurred_at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(occurred_at).map_or_else(
        |_| occurred_at.to_string(),
        |at| at.format("%b %-d, %Y").to_string(),
    )
}

/// The list's date column, as a mail client prints it ([`crate::inbox::mail_date`]).
fn list_date(occurred_at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(occurred_at).map_or_else(
        |_| occurred_at.to_string(),
        |at| crate::inbox::mail_date(at.to_utc(), chrono::Utc::now()),
    )
}

/// Who an entry is from, as the list's first column names it.
fn who(message: &CommunicationRow) -> String {
    let author = || {
        message
            .author_name
            .clone()
            .unwrap_or_else(|| "Navigator".to_string())
    };
    if message.channel == "note" {
        author()
    } else {
        message
            .counterparty
            .clone()
            .or_else(|| message.author_name.clone())
            .unwrap_or_else(author)
    }
}

/// The Communications tab (`matterComms`): the note composer, then every note, email, call and meeting on the matter
/// as an inbox — one line each, newest first, a page at a time. A line opens the whole entry in a reading dialog that
/// is the same size for every entry and scrolls inside. Notes are firm-internal and never reach a client view.
pub fn communications_tab(view: &LawyerDetailView) -> Element {
    let (current, total_pages) = {
        let (_, current, total_pages) = crate::components::pagination::position(
            view.communications_offset,
            PER_PAGE,
            view.communications_total,
        );
        (
            u32::try_from(current).unwrap_or(u32::MAX),
            u32::try_from(total_pages).unwrap_or(u32::MAX),
        )
    };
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
            if let Some(plan) = &view.plan { {crate::plan_header::plan_log(plan, &view.plan_log)} }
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
                if view.communications.is_empty() {
                    div { class: "empty",
                        "No communications logged yet. Email logged on this project lands here with or without a call."
                    }
                } else {
                    table { class: "table inbox-table", "aria-label": "Communications",
                        thead {
                            tr {
                                th { scope: "col", "From" }
                                th { scope: "col", "Subject" }
                                th { scope: "col", class: "inbox-table__date", "Date" }
                            }
                        }
                        tbody {
                            for message in &view.communications {
                                {communication_line(message)}
                            }
                        }
                    }
                }
            }
            for message in &view.communications {
                {communication_dialog(view, message)}
            }
            // A plan email outside this page of the feed still opens from the plan's history.
            for message in view.plan_log.iter().filter_map(|row| row.message.as_ref())
                .filter(|message| view.communications.iter().all(|shown| shown.id != message.id))
            {
                {communication_dialog(view, message)}
            }
            if view.communications_total > 0 {
                crate::components::Pagination {
                    current,
                    total: total_pages,
                    page_size: u32::try_from(PER_PAGE).unwrap_or(u32::MAX),
                    base_path: format!("/app/projects/{}/communications", view.code),
                }
            }
        }
    }
}

/// One entry as one line: who, then its subject and the start of its body ellipsized, then the date. The subject
/// is a button that opens the entry's reading dialog through the browser's own dialog command, so it works before
/// the page hydrates.
fn communication_line(message: &CommunicationRow) -> Element {
    let dialog_id = format!("communication-{}", message.id);
    let subject = message
        .subject
        .clone()
        .unwrap_or_else(|| kind_label(message));
    let snippet: String = message
        .body
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    rsx! {
        tr { class: "inbox-table__row", id: "communication-row-{message.id}",
            td { class: "inbox-table__sender",
                span { class: "inbox-channel-icon", "aria-hidden": "true", {crate::redesign::ic(kind_icon(&message.channel))} }
                b { "{who(message)}" }
            }
            td { class: "inbox-table__subject",
                button {
                    class: "nav-row-open",
                    r#type: "button",
                    "command": "show-modal",
                    "commandfor": "{dialog_id}",
                    "aria-haspopup": "dialog",
                    "{subject}"
                }
                if let Some((place, total)) = message.thread_place {
                    span { class: "tag grey", "{place} of {total} in thread" }
                }
                if message.meeting_url.is_none() && !snippet.is_empty() {
                    span { class: "inbox-table__preview muted", " — {snippet}" }
                }
            }
            td { class: "inbox-table__date muted",
                time { datetime: "{message.occurred_at}", title: "{kind_label(message)} · {when(&message.occurred_at)}",
                    "{list_date(&message.occurred_at)}"
                }
            }
        }
    }
}

/// The reading dialog for one entry: the same size as every other, its content scrolling inside.
fn communication_dialog(view: &LawyerDetailView, message: &CommunicationRow) -> Element {
    let dialog_id = format!("communication-{}", message.id);
    rsx! {
        dialog { id: "{dialog_id}", class: "inbox-pane", "closedby": "any", "aria-labelledby": "{dialog_id}-title",
            div { class: "inbox-pane__body",
                div { class: "inbox-pane__header",
                    h2 { id: "{dialog_id}-title", class: "inbox-pane__title", "{kind_label(message)}" }
                    button {
                        class: "nav-btn nav-btn--secondary inbox-compose__close",
                        r#type: "button",
                        "command": "close",
                        "commandfor": "{dialog_id}",
                        "aria-label": "Close",
                        span { "aria-hidden": "true", "×" }
                    }
                }
                div { class: "inbox-pane__thread detail-communication",
                    div {
                        if message.channel == "note" {
                            b { "{who(message)}" }
                            " added a note"
                            if let Some(subject) = message.subject.as_ref() { ": {subject}" }
                        } else {
                            b { "{who(message)}" }
                            if let Some(subject) = message.subject.as_ref() { " · {subject}" }
                        }
                        div { class: "meta", "{kind_label(message)} · {when(&message.occurred_at)}" }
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
                        p { class: "detail-communication__body inbox-message__body", style: "margin:0", "{message.body}" }
                    }
                    for (id, name) in &message.documents {
                        div { a { class: "nav-link", href: "/app/projects/{view.code}/documents/{id}", "{name}" } }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{communications_tab, feed_page, notes_tab, CommunicationRow, PER_PAGE};
    use crate::lawyer_project_detail::LawyerDetailView;

    /// The view as the loader hands it to the Communications tab: the requested page of the feed.
    fn paged(mut view: LawyerDetailView, offset: u64) -> LawyerDetailView {
        let (page, offset, total) = feed_page(&view.notes, &view.correspondence, offset);
        view.communications = page;
        view.communications_offset = offset;
        view.communications_total = total;
        view
    }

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
            thread: None,
            thread_place: None,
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
                ..CommunicationRow::default()
            }],
            ..LawyerDetailView::default()
        };
        let html = dioxus_ssr::render_element(communications_tab(&paged(view, 0)));
        assert!(html.contains("Order.pdf</a>"), "{html}");
        assert!(html.contains("Email received · Oct 30, 2026"), "{html}");
        assert!(html.contains("clerk@courts.example"), "{html}");
        assert!(html.contains("NEF re D.I. 12"), "{html}");
    }

    #[test]
    fn a_filed_thread_stays_together_at_its_newest_message() {
        let row = |id: &str, day: u8, thread: Option<&str>| CommunicationRow {
            id: id.into(),
            channel: "email_inbound".into(),
            thread: thread.map(Into::into),
            occurred_at: format!("2026-12-0{day}T12:00:00Z"),
            ..CommunicationRow::default()
        };
        let rows = [
            row("first", 1, Some("t")),
            row("other", 2, None),
            row("reply", 3, Some("t")),
            row("single", 4, Some("s")),
        ];
        let (page, _, total) = feed_page(&[], &rows, 0);
        assert_eq!(total, 4);
        let order: Vec<_> = page
            .iter()
            .map(|row| (row.id.as_str(), row.thread_place))
            .collect();
        assert_eq!(
            order,
            [
                ("single", None),
                ("reply", Some((2, 2))),
                ("first", Some((1, 2))),
                ("other", None),
            ]
        );
        let html = dioxus_ssr::render_element(communications_tab(&LawyerDetailView {
            communications: page,
            ..LawyerDetailView::default()
        }));
        assert!(html.contains("2 of 2 in thread"), "{html}");
    }

    #[test]
    fn a_plan_email_opens_once_whether_or_not_the_feed_shows_it() {
        let email = |id: &str| CommunicationRow {
            id: id.into(),
            subject: Some("Claim received".into()),
            ..note_row("Claim received")
        };
        let view = LawyerDetailView {
            plan: Some(crate::plan_header::PlanHeader::default()),
            plan_log: ["shown", "older"]
                .map(|id| crate::plan_header::PlanLogRow {
                    message: Some(email(id)),
                    ..Default::default()
                })
                .into(),
            communications: vec![email("shown")],
            ..LawyerDetailView::default()
        };
        let html = dioxus_ssr::render_element(communications_tab(&view));
        for id in ["shown", "older"] {
            let dialog = format!(r#"<dialog id="communication-{id}""#);
            assert_eq!(html.matches(&dialog).count(), 1, "{id}: {html}");
        }
    }

    #[test]
    fn meeting_sharing_requires_a_separate_summary_on_the_lawyer_tab() {
        let mut view = LawyerDetailView {
            communications: vec![CommunicationRow {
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
        view.communications[0].summary_shared = true;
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
        let html = dioxus_ssr::render_element(communications_tab(&paged(view, 0)));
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

    /// Each entry is one line whose subject opens a reading dialog; the body reads in full only inside it.
    #[test]
    fn each_entry_is_one_line_that_opens_its_reading_dialog() {
        let mut email = note_row("ignored");
        email.id = "e1".into();
        email.channel = "email_inbound".into();
        email.counterparty = Some("counsel@example.com".into());
        email.subject = Some("Proposed schedule".into());
        email.body = "First line.\n\nSecond paragraph.".into();
        let view = LawyerDetailView {
            correspondence: vec![email],
            ..LawyerDetailView::default()
        };
        let html = dioxus_ssr::render_element(communications_tab(&paged(view, 0)));
        assert!(
            html.contains(r#"command="show-modal" commandfor="communication-e1""#),
            "{html}"
        );
        assert!(html.contains(" — First line. Second paragraph."), "{html}");
        assert!(
            html.contains(r#"<dialog id="communication-e1" class="inbox-pane""#),
            "{html}"
        );
        assert!(html.contains("First line.\n\nSecond paragraph."), "{html}");
    }

    /// The list pages through the shared pager, newest first, keeping its own address.
    #[test]
    fn a_long_feed_pages_with_the_shared_pager() {
        let notes: Vec<CommunicationRow> = (0..PER_PAGE + 3)
            .map(|day| {
                let mut note = note_row(&format!("Note {day}"));
                note.id = format!("n{day}");
                note.occurred_at = format!("2026-10-01T{:02}:{:02}:00Z", day / 60, day % 60);
                note
            })
            .collect();
        let view = LawyerDetailView {
            code: "acme".into(),
            notes,
            ..LawyerDetailView::default()
        };
        let first = dioxus_ssr::render_element(communications_tab(&paged(view.clone(), 0)));
        assert!(first.contains("Page 1 of 2"), "{first}");
        assert!(
            first.contains(r#"href="/app/projects/acme/communications?page%5Boffset%5D=25""#),
            "{first}"
        );
        assert!(
            first.contains("Note 27") && !first.contains(">Note 0<"),
            "{first}"
        );
        let second = dioxus_ssr::render_element(communications_tab(&paged(view, 25)));
        assert!(
            second.contains("Page 2 of 2") && second.contains("Note 0"),
            "{second}"
        );
        assert!(!second.contains("Note 27"), "{second}");
    }

    /// Every channel reads in plain words in the dialog title, and an undated or
    /// unparsable timestamp prints as stored.
    #[test]
    fn each_channel_reads_in_plain_words() {
        let rows: Vec<CommunicationRow> = [
            ("sms_inbound", "inbound", "Text received"),
            ("sms_outbound", "outbound", "Text sent"),
            ("call", "outbound", "Call · outbound"),
            ("portal_message", "inbound", "portal message · inbound"),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (channel, direction, _))| CommunicationRow {
            id: format!("c{index}"),
            channel: channel.into(),
            direction: direction.into(),
            author_name: Some("Aries Attorney".into()),
            body: "Body text".into(),
            occurred_at: "yesterday".into(),
            ..CommunicationRow::default()
        })
        .collect();
        let view = LawyerDetailView {
            communications: rows,
            communications_total: 4,
            ..LawyerDetailView::default()
        };
        let html = dioxus_ssr::render_element(communications_tab(&view));
        for label in [
            "Text received",
            "Text sent",
            "Call · outbound",
            "portal message · inbound",
        ] {
            assert!(
                html.contains(&format!("{label} · yesterday")),
                "{label}: {html}"
            );
        }
        // No counterparty: the line falls back to the author's name.
        assert!(html.contains("<b>Aries Attorney</b>"), "{html}");
        // No subject: the line's button names the kind instead.
        assert!(html.contains(">Text received</button>"), "{html}");
    }

    /// A note without an author is Navigator's; a message with neither a
    /// counterparty nor an author is too.
    #[test]
    fn an_unattributed_entry_reads_as_navigator() {
        let mut note = note_row("Unsigned");
        note.author_name = None;
        let mut email = note.clone();
        email.id = "e".into();
        email.channel = "email_inbound".into();
        email.subject = None;
        let view = LawyerDetailView {
            communications: vec![note.clone(), email],
            notes: vec![note],
            ..LawyerDetailView::default()
        };
        let html = dioxus_ssr::render_element(communications_tab(&view));
        assert_eq!(html.matches("<b>Navigator</b>").count(), 4, "{html}");
        let notes = dioxus_ssr::render_element(notes_tab(&view));
        assert!(notes.contains("Navigator"), "{notes}");
    }

    #[test]
    fn the_communications_tab_empty_state_says_emails_need_no_call() {
        let view = LawyerDetailView::default();
        let html = dioxus_ssr::render_element(communications_tab(&view));
        assert!(html.contains("with or without a call"), "{html}");
    }
}

#[cfg(all(test, feature = "server"))]
mod server_tests {
    use super::{communication_views, READER_CHARS};
    use std::collections::HashMap;
    use store::communications::Communication;

    fn communication(channel: &str, source_ref: Option<&str>) -> Communication {
        serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::now_v7(), "project_id": uuid::Uuid::nil(), "channel": channel,
            "direction": "inbound", "author_person_id": null, "counterparty": "counsel@example.com",
            "counterparty_role": null, "subject": "Subject", "body": "Body", "source_ref": source_ref,
            "occurred_at": "2026-12-03T12:00:00Z", "agreements": [],
            "inserted_at": "2026-12-03T20:00:00Z", "updated_at": "2026-12-04T20:00:00Z",
        }))
        .unwrap()
    }

    fn asset(filename: Option<&str>, source_message_id: Option<&str>) -> store::assets::Asset {
        serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::now_v7(), "storage_key": "blobs/example", "content_type": "application/pdf",
            "byte_size": 1, "sha256_hex": "0".repeat(64), "filename": filename, "visibility": "internal",
            "source_message_id": source_message_id,
            "inserted_at": "2026-12-03T20:00:00Z", "updated_at": "2026-12-03T20:00:00Z",
        }))
        .unwrap()
    }

    #[test]
    fn the_thread_splits_into_notes_and_correspondence_with_their_documents() {
        let author = uuid::Uuid::now_v7();
        let mut note = communication("note", None);
        note.author_person_id = Some(author);
        note.body = "x".repeat(READER_CHARS + 5);
        let raw = asset(None, None);
        let attached = asset(Some("Order.pdf"), Some("message-1"));
        let filed = asset(Some("Exhibit.pdf"), Some("-a-b.example.com-"));
        let mut inbox = communication("email_inbound", Some("inbox:message-1"));
        inbox.asset_id = Some(raw.id);
        let eml = communication("email_inbound", Some("eml:<a@b.example.com>"));
        let meeting_id = uuid::Uuid::now_v7();
        let meeting = communication("notion_meeting", Some(&meeting_id.to_string()));
        let summary = communication("meeting_summary", Some(&meeting.id.to_string()));
        let rows = [note, inbox, eml, meeting.clone(), summary];
        let (notes, correspondence) = communication_views(
            &rows,
            &[raw.clone(), attached, filed],
            &HashMap::from([(author, "Aries Attorney".to_string())]),
            &HashMap::from([(rows[1].id, uuid::Uuid::from_u128(5))]),
        );
        assert_eq!(
            correspondence[0].thread,
            Some(uuid::Uuid::from_u128(5).to_string())
        );
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].author_name.as_deref(), Some("Aries Attorney"));
        assert_eq!(notes[0].body.chars().count(), READER_CHARS + 1);
        assert!(notes[0].body.ends_with('…'));
        assert_eq!(correspondence.len(), 4);
        assert_eq!(
            correspondence[0].documents,
            vec![
                (raw.id.to_string(), "Document".to_string()),
                (correspondence[0].documents[1].0.clone(), "Order.pdf".into()),
            ]
        );
        assert_eq!(correspondence[1].documents.len(), 1);
        assert_eq!(correspondence[1].documents[0].1, "Exhibit.pdf");
        let shown = &correspondence[2];
        assert_eq!(
            shown.meeting_url.as_deref(),
            Some(format!("https://www.notion.so/{}", meeting_id.simple()).as_str())
        );
        assert!(shown.summary_shared);
        assert_eq!(shown.body, meeting.updated_at.to_rfc3339());
        assert!(correspondence[3].meeting_url.is_none());
        assert_eq!(correspondence[3].body, "Body");
    }
}
