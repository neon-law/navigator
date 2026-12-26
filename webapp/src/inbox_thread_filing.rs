//! The Inbox thread's **File to matter** control and its review step.
//!
//! The loader reads the store's list of Messages and attachments and their
//! filing state; the view posts one confirmation over that exact list. The
//! portal owns the POST door and starts the filing workers.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::inbox::{ProjectOption, INBOX_PATH};

/// What the thread page shows about filing this thread.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadFilingView {
    pub conversation: String,
    /// Open Projects the viewer can see, the suggested one first.
    pub projects: Vec<ProjectOption>,
    /// Why the first Project is suggested; absent without a suggestion.
    pub suggestion: Option<String>,
    pub filed: Vec<FiledProjectView>,
    pub review: Option<FilingReviewView>,
    /// The chosen Project does not accept this thread from this viewer.
    pub refused: bool,
}

/// A Project that already holds part or all of the thread.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiledProjectView {
    pub name: String,
    pub href: String,
    pub on_file: usize,
    pub total: usize,
}

/// The list one confirmation covers.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilingReviewView {
    pub project_id: String,
    pub project: String,
    pub revision: String,
    /// The listed Message ids, comma-separated, as the form posts them.
    pub messages: String,
    pub items: Vec<FilingItemView>,
    pub kinds: Vec<String>,
    /// Whether confirming would file anything.
    pub fileable: bool,
    pub attachments_off: bool,
    pub queued: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilingItemView {
    pub label: String,
    pub state: String,
    pub attachment: bool,
    /// The document-kind field of an attachment still to file.
    pub kind_field: Option<String>,
}

#[cfg(feature = "server")]
#[derive(Default, Deserialize)]
struct FilingQuery {
    file_to: Option<uuid::Uuid>,
    filing_queued: Option<bool>,
}

/// Load the control for an email thread; `None` where filing does not apply.
#[cfg(feature = "server")]
pub(crate) async fn load(
    db: &store::application_store::ApplicationStore,
    actor: uuid::Uuid,
    detail: &store::inbox::IntakeDetail,
    mut projects: Vec<ProjectOption>,
) -> Result<Option<ThreadFilingView>, ServerFnError> {
    use store::inbox::InboxError;
    use store::inbox_triage::thread;

    let unavailable =
        |_: InboxError| ServerFnError::new("could not load the thread's filing state");
    let conversation = &detail.conversation;
    if conversation.channel != store::inbox::channel::EMAIL || conversation.trashed_at.is_some() {
        return Ok(None);
    }
    if let Some(assigned) = conversation.project_id {
        projects.retain(|project| project.id == assigned.to_string());
    }
    let mut suggestion = None;
    for message in detail.messages.iter().rev() {
        let triage = store::inbox_triage::find_for_message(db, message.id)
            .await
            .map_err(unavailable)?;
        let Some((project, rationale)) = triage
            .and_then(|row| Some((row.suggested_project_id?, row.rationale.unwrap_or_default())))
        else {
            continue;
        };
        if let Some(position) = projects
            .iter()
            .position(|option| option.id == project.to_string())
        {
            projects[..=position].rotate_right(1);
            suggestion = Some(rationale);
            break;
        }
    }
    let filed = thread::progress(db, actor, conversation)
        .await
        .map_err(unavailable)?
        .into_iter()
        .map(|progress| FiledProjectView {
            href: format!("/app/projects/{}/communications", progress.project.code),
            name: progress.project.name,
            on_file: progress.on_file,
            total: progress.total,
        })
        .collect();
    let query =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<FilingQuery>, _>()
            .await
            .map(|axum::extract::Query(query)| query)
            .unwrap_or_default();
    let chosen = query.file_to.map(|id| id.to_string());
    let chosen = projects
        .iter()
        .find(|project| Some(&project.id) == chosen.as_ref());
    let review = match (query.file_to, chosen) {
        (Some(id), Some(option)) => match thread::review(db, actor, conversation.id, id).await {
            Ok(review) => Some(review_view(
                &review,
                option,
                &detail.messages,
                query.filing_queued.unwrap_or(false),
            )),
            Err(InboxError::Denied | InboxError::NotFound) => None,
            Err(error) => return Err(unavailable(error)),
        },
        _ => None,
    };
    Ok(Some(ThreadFilingView {
        conversation: conversation.id.to_string(),
        projects,
        suggestion,
        filed,
        refused: query.file_to.is_some() && review.is_none(),
        review,
    }))
}

#[cfg(feature = "server")]
fn review_view(
    review: &store::inbox_triage::thread::ThreadReview,
    project: &ProjectOption,
    messages: &[store::inbox::Message],
    queued: bool,
) -> FilingReviewView {
    use store::inbox_triage::thread::ItemState;

    let attachments_off = !workflows::trigger::inbox_attachment_filing_enabled();
    let mut items = Vec::new();
    let mut fileable = false;
    let mut unfiled_attachments = false;
    for message in &review.messages {
        let excerpt: String = messages
            .iter()
            .find(|row| row.id == message.message_id)
            .map(|row| {
                row.body
                    .split_whitespace()
                    .take(12)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let direction = if message.direction == store::inbox::direction::OUTBOUND {
            "Sent"
        } else {
            "Received"
        };
        let day = message.occurred_at.get(..10).unwrap_or_default();
        fileable |= message.state == ItemState::NotFiled;
        items.push(FilingItemView {
            label: format!("{direction} {day}: {excerpt}"),
            state: message.state.label().into(),
            attachment: false,
            kind_field: None,
        });
        for attachment in &message.attachments {
            let unfiled = attachment.state == ItemState::NotFiled;
            unfiled_attachments |= unfiled;
            fileable |= unfiled && !attachments_off;
            items.push(FilingItemView {
                label: attachment.filename.clone(),
                state: attachment.state.label().into(),
                attachment: true,
                kind_field: (unfiled && !attachments_off)
                    .then(|| format!("kind:{}:{}", message.message_id, attachment.position)),
            });
        }
    }
    FilingReviewView {
        project_id: review.project_id.to_string(),
        project: project.label.clone(),
        revision: review.revision.clone(),
        messages: review
            .messages
            .iter()
            .map(|message| message.message_id.to_string())
            .collect::<Vec<_>>()
            .join(","),
        items,
        kinds: rules::kind::Kind::ALL
            .iter()
            .filter(|kind| kind.valid_for(rules::kind::Lane::Asset))
            .map(|kind| kind.as_str().to_owned())
            .collect(),
        fileable,
        attachments_off: attachments_off && unfiled_attachments,
        queued,
    }
}

/// The action bar's Project picker; it opens the review step.
pub(crate) fn file_control(filing: Option<&ThreadFilingView>) -> Element {
    let Some(filing) = filing.filter(|filing| !filing.projects.is_empty()) else {
        return rsx! {};
    };
    let suggested = filing.suggestion.as_ref().map(|_| &filing.projects[0].id);
    rsx! {
        details { class: "inbox-actionbar__menu",
            summary { class: "nav-btn", "File to matter" }
            form { action: "{INBOX_PATH}/{filing.conversation}", method: "get",
                class: "inbox-actionbar__panel card", aria_label: "File to matter",
                label { r#for: "inbox-file-project", "Matter" }
                select { id: "inbox-file-project", name: "file_to", class: "nav-input", required: true,
                    if suggested.is_none() {
                        option { value: "", "Choose a matter…" }
                    }
                    for project in filing.projects.iter() {
                        option { key: "{project.id}", value: "{project.id}",
                            if suggested == Some(&project.id) { "Suggested: {project.label}" } else { "{project.label}" }
                        }
                    }
                }
                if let Some(reason) = filing.suggestion.as_ref().filter(|reason| !reason.is_empty()) {
                    p { class: "small muted", "{reason}" }
                }
                button { class: "nav-btn", r#type: "submit", "Review items" }
            }
        }
    }
}

/// Which matters hold this thread, with links to their correspondence.
pub(crate) fn filed_summary(filing: Option<&ThreadFilingView>) -> Element {
    let filed = filing.map_or(&[][..], |filing| &filing.filed);
    rsx! {
        for project in filed.iter() {
            p { key: "{project.href}", class: "small", role: "status",
                "Filed to "
                a { class: "nav-link", href: "{project.href}", "{project.name}" }
                ": {project.on_file} of {project.total} items on file."
            }
        }
        if filing.is_some_and(|filing| filing.refused) {
            p { class: "callout warn", role: "alert", "This thread cannot be filed to that matter." }
        }
    }
}

/// The review step: every item with its state, and one confirmation.
pub(crate) fn review_card(filing: Option<&ThreadFilingView>, csrf: &str) -> Element {
    let Some((filing, review)) = filing.and_then(|filing| Some((filing, filing.review.as_ref()?)))
    else {
        return rsx! {};
    };
    rsx! {
        section { class: "card", id: "inbox-file-review", aria_labelledby: "inbox-file-review-title",
            div { class: "card-head", h2 { id: "inbox-file-review-title", "File to {review.project}" } }
            form { class: "card-body stack", action: "{INBOX_PATH}/{filing.conversation}/file", method: "post",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                input { r#type: "hidden", name: "project_id", value: "{review.project_id}" }
                input { r#type: "hidden", name: "review_revision", value: "{review.revision}" }
                input { r#type: "hidden", name: "messages", value: "{review.messages}" }
                if review.queued {
                    p { role: "status", "Filing has started. Reload this page to see what is on file." }
                }
                table { class: "table",
                    thead { tr { th { scope: "col", "Item" } th { scope: "col", "Status" } } }
                    tbody {
                        for (index, item) in review.items.iter().enumerate() {
                            tr { key: "{index}",
                                td {
                                    if item.attachment { "Attachment: " }
                                    "{item.label}"
                                }
                                td {
                                    "{item.state}"
                                    if let Some(name) = item.kind_field.as_ref() {
                                        select { name: "{name}", class: "nav-input", required: true,
                                            aria_label: "Document kind for {item.label}",
                                            option { value: "", "Select a document kind" }
                                            for kind in review.kinds.iter() {
                                                option { key: "{kind}", value: "{kind}", "{kind}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if review.attachments_off {
                    p { class: "small muted", "Attachment filing is turned off. Only messages will be filed." }
                }
                if review.fileable {
                    button { class: "nav-btn nav-btn--primary", r#type: "submit", "File the listed items" }
                } else {
                    p { class: "small muted", "Nothing on this list is left to file here." }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filing() -> ThreadFilingView {
        ThreadFilingView {
            conversation: "c1".into(),
            projects: vec![
                ProjectOption {
                    id: "p1".into(),
                    label: "Alpha (alpha)".into(),
                },
                ProjectOption {
                    id: "p2".into(),
                    label: "Beta (beta)".into(),
                },
            ],
            suggestion: Some("The correspondent matches one open Project in this Firm.".into()),
            filed: vec![FiledProjectView {
                name: "Alpha".into(),
                href: "/app/projects/alpha/communications".into(),
                on_file: 1,
                total: 3,
            }],
            review: Some(FilingReviewView {
                project_id: "p1".into(),
                project: "Alpha (alpha)".into(),
                revision: "r1".into(),
                messages: "m1,m2".into(),
                items: vec![
                    FilingItemView {
                        label: "Received 2026-12-01: Hello".into(),
                        state: "On file".into(),
                        attachment: false,
                        kind_field: None,
                    },
                    FilingItemView {
                        label: "notice.pdf".into(),
                        state: "Not yet filed".into(),
                        attachment: true,
                        kind_field: Some("kind:m1:0".into()),
                    },
                ],
                kinds: vec!["exhibit".into()],
                fileable: true,
                attachments_off: false,
                queued: false,
            }),
            refused: false,
        }
    }

    #[test]
    fn the_picker_puts_the_suggested_matter_first_with_its_reason() {
        let mut view = filing();
        let html = dioxus_ssr::render_element(file_control(Some(&view)));
        assert!(html.contains("Suggested: Alpha (alpha)"), "{html}");
        assert!(html.contains("The correspondent matches one"), "{html}");
        assert!(!html.contains("Choose a matter"), "{html}");

        view.suggestion = None;
        let html = dioxus_ssr::render_element(file_control(Some(&view)));
        assert!(html.contains("Choose a matter"), "{html}");
        assert!(!html.contains("Suggested"), "{html}");

        view.projects.clear();
        assert!(!dioxus_ssr::render_element(file_control(Some(&view))).contains("File to matter"));
    }

    #[test]
    fn the_review_posts_exactly_the_listed_items_once() {
        let mut view = filing();
        let html = dioxus_ssr::render_element(review_card(Some(&view), "token"));
        assert!(html.contains(r#"action="/app/inbox/c1/file""#), "{html}");
        assert!(html.contains(r#"value="m1,m2""#), "{html}");
        assert!(html.contains(r#"name="kind:m1:0""#), "{html}");
        assert_eq!(html.matches("<button").count(), 1, "{html}");

        let review = view.review.as_mut().unwrap();
        review.fileable = false;
        review.attachments_off = true;
        review.queued = true;
        let html = dioxus_ssr::render_element(review_card(Some(&view), "token"));
        assert!(!html.contains("<button"), "{html}");
        assert!(html.contains("Attachment filing is turned off"), "{html}");
        assert!(html.contains("Filing has started"), "{html}");

        assert!(dioxus_ssr::render_element(review_card(None, "token")).is_empty());
    }

    #[test]
    fn the_thread_links_to_the_matter_that_holds_it() {
        let mut view = filing();
        let html = dioxus_ssr::render_element(filed_summary(Some(&view)));
        assert!(!html.contains("cannot be filed"), "{html}");
        view.refused = true;
        let refused = dioxus_ssr::render_element(filed_summary(Some(&view)));
        assert!(
            refused.contains("cannot be filed to that matter"),
            "{refused}"
        );
        assert!(
            html.contains(r#"href="/app/projects/alpha/communications""#),
            "{html}"
        );
        assert!(html.contains("1 of 3 items on file"), "{html}");
    }
}
