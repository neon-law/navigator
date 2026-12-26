//! Filing a whole email Conversation to one Project with one confirmation.
//!
//! This module lists every Message and attachment with its filing state,
//! records the lawyer's approval of exactly that list, and prepares the
//! per-Message and per-attachment approvals in [`super`]. The durable workers
//! recheck each approval before they write; starting them belongs to the
//! portal.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    filing_source_is_reviewable, find_for_message, latest_assignment_id, queue_attachment_filing,
    record, require_filing_destination, require_project_side, write_review_decision,
    AttachmentFilingApproval, FilingApproval, InboxTriage, NewInboxTriage, PrivilegeLabel,
    ReviewDecision, TriageDisposition, RULES_ONLY_PROMPT,
};
use crate::application_store::ApplicationStore;
use crate::inbox::{filing::filed_projects, Conversation, InboxError, Message};
use crate::projects::Project;

const CHOSEN_BY_LAWYER: &str = "human override: the lawyer filed this thread to the Project";

/// Where one listed Message or attachment stands for the chosen Project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    OnFile,
    NotFiled,
    FiledElsewhere,
    /// A draft or reply that has no received original to file.
    NotFileable,
}

impl ItemState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OnFile => "On file",
            Self::NotFiled => "Not yet filed",
            Self::FiledElsewhere => "Already filed elsewhere",
            Self::NotFileable => "Not available to file",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadAttachment {
    pub asset_id: Uuid,
    pub position: i64,
    pub filename: String,
    pub state: ItemState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadMessage {
    pub message_id: Uuid,
    pub direction: String,
    pub occurred_at: String,
    pub state: ItemState,
    pub attachments: Vec<ThreadAttachment>,
}

/// The list shown to the lawyer. `revision` names the Project, the current
/// Inbox Assignment, and the exact Messages and attachments listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadReview {
    pub project_id: Uuid,
    pub revision: String,
    pub messages: Vec<ThreadMessage>,
}

impl ThreadReview {
    fn on_file(&self) -> usize {
        self.messages
            .iter()
            .flat_map(|message| {
                std::iter::once(message.state).chain(message.attachments.iter().map(|a| a.state))
            })
            .filter(|state| *state == ItemState::OnFile)
            .count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentKind {
    pub message_id: Uuid,
    pub position: i64,
    pub kind: String,
}

/// One confirmation over the listed Messages and their attachments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadApproval {
    pub conversation_id: Uuid,
    pub project_id: Uuid,
    pub review_revision: String,
    pub messages: Vec<Uuid>,
    pub kinds: Vec<AttachmentKind>,
}

/// How much of a Conversation is on one Project the reader can see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadProgress {
    pub project: Project,
    pub on_file: usize,
    pub total: usize,
}

/// List the thread as it would be filed to the Project. Reads no body and
/// leaves the Conversation's read state alone.
///
/// # Errors
///
/// Denies a person who cannot file to the Project; [`InboxError::NotFound`]
/// when the Conversation is not email or cannot go to it.
pub async fn review(
    db: &ApplicationStore,
    actor_id: Uuid,
    conversation_id: Uuid,
    project_id: Uuid,
) -> Result<ThreadReview, InboxError> {
    let conversation = destination(db, actor_id, conversation_id, project_id).await?;
    let messages = states(db, &conversation, project_id).await?;
    listed(db, &conversation, project_id, messages).await
}

async fn destination(
    db: &ApplicationStore,
    actor_id: Uuid,
    conversation_id: Uuid,
    project_id: Uuid,
) -> Result<Conversation, InboxError> {
    let actor = crate::inbox::load_person(db, actor_id).await?;
    require_project_side(db, &actor, project_id).await?;
    let conversation = crate::inbox::conversation_by_id(db, conversation_id)
        .await?
        .filter(|conversation| conversation.channel == crate::inbox::channel::EMAIL)
        .ok_or(InboxError::NotFound)?;
    require_filing_destination(db, &actor, &conversation, project_id).await?;
    Ok(conversation)
}

async fn listed(
    db: &ApplicationStore,
    conversation: &Conversation,
    project_id: Uuid,
    messages: Vec<ThreadMessage>,
) -> Result<ThreadReview, InboxError> {
    let items: Vec<_> = messages
        .iter()
        .map(|message| {
            let attachments: Vec<_> = message
                .attachments
                .iter()
                .map(|attachment| (attachment.asset_id, attachment.position))
                .collect();
            (message.message_id, attachments)
        })
        .collect();
    let assignment = latest_assignment_id(db, conversation.id).await?;
    let scope = serde_json::json!([conversation.id, project_id, assignment, items]).to_string();
    Ok(ThreadReview {
        project_id,
        revision: crate::assets::sha256_hex(scope.as_bytes()),
        messages,
    })
}

async fn states(
    db: &ApplicationStore,
    conversation: &Conversation,
    project_id: Uuid,
) -> Result<Vec<ThreadMessage>, InboxError> {
    let mut listed = Vec::new();
    for message in crate::inbox::messages_for_reporting(db, conversation.id).await? {
        if message.direction != crate::inbox::direction::INTERNAL {
            listed.push(message_state(db, conversation, &message, project_id).await?);
        }
    }
    Ok(listed)
}

async fn message_state(
    db: &ApplicationStore,
    conversation: &Conversation,
    message: &Message,
    project_id: Uuid,
) -> Result<ThreadMessage, InboxError> {
    let filed = filed_projects(conversation, message).await?;
    let open = if filing_source_is_reviewable(conversation, message) {
        ItemState::NotFiled
    } else {
        ItemState::NotFileable
    };
    let state = if filed.contains(&project_id) {
        ItemState::OnFile
    } else if filed.is_empty() {
        open
    } else {
        ItemState::FiledElsewhere
    };
    let mut documents = Vec::new();
    for source in std::iter::once(message.id.to_string()).chain(message.provider_message_id.clone())
    {
        documents.extend(
            crate::assets::find_by_source_message_id(db, project_id, &source)
                .await
                .map_err(|error| InboxError::Db(error.to_string()))?,
        );
    }
    let attachments = crate::inbox::message_assets(db, conversation.firm_id, message.id)
        .await?
        .into_iter()
        .map(|link| ThreadAttachment {
            state: if documents
                .iter()
                .any(|asset| asset.sha256_hex == link.sha256 && asset.purged_at.is_none())
            {
                ItemState::OnFile
            } else if state == ItemState::OnFile {
                open
            } else {
                state
            },
            asset_id: link.asset_id,
            position: link.position,
            filename: link.filename,
        })
        .collect();
    Ok(ThreadMessage {
        message_id: message.id,
        direction: message.direction.clone(),
        occurred_at: message.occurred_at.clone(),
        state,
        attachments,
    })
}

/// Record one approval of the listed items and prepare its filings. A Message
/// that arrived after the list was shown is not in it and stays unfiled.
/// Attachment jobs are queued here; the caller starts the returned Message
/// filings. Repeating the action covers only what is still unfiled.
///
/// With `file_attachments` off, only Messages are prepared.
///
/// # Errors
///
/// Denies a person who cannot file to the Project. [`InboxError::Invalid`]
/// when the list no longer matches or an attachment has no document kind.
pub async fn approve(
    db: &ApplicationStore,
    actor_id: Uuid,
    approval: &ThreadApproval,
    file_attachments: bool,
) -> Result<Vec<FilingApproval>, InboxError> {
    let conversation =
        destination(db, actor_id, approval.conversation_id, approval.project_id).await?;
    let mut messages = states(db, &conversation, approval.project_id).await?;
    messages.retain(|message| approval.messages.contains(&message.message_id));
    let review = listed(db, &conversation, approval.project_id, messages).await?;
    if review.messages.is_empty() || review.revision != approval.review_revision {
        return Err(InboxError::Invalid(
            "The thread changed since this list was shown. Review it again.".into(),
        ));
    }
    let kinds = if file_attachments {
        chosen_kinds(&review, &approval.kinds)?
    } else {
        Vec::new()
    };
    record_approval(actor_id, &conversation, &review, &kinds).await?;

    let assignment_id = latest_assignment_id(db, conversation.id).await?;
    let mut filings = Vec::new();
    for message in &review.messages {
        let attachments: Vec<_> = message
            .attachments
            .iter()
            .filter_map(|attachment| {
                kinds
                    .iter()
                    .find(|kind| {
                        kind.message_id == message.message_id
                            && kind.position == attachment.position
                    })
                    .map(|kind| (attachment, kind.kind.clone()))
            })
            .collect();
        let file_message = message.state == ItemState::NotFiled;
        if !file_message && attachments.is_empty() {
            continue;
        }
        let triage = decide(
            db,
            &conversation,
            message.message_id,
            review.project_id,
            file_message,
        )
        .await?;
        let filing = FilingApproval {
            triage_id: triage.id,
            message_id: message.message_id,
            project_id: approval.project_id,
            approved_by: actor_id,
            review_revision: triage.updated_at,
            assignment_id,
        };
        for (attachment, kind) in attachments {
            let job = AttachmentFilingApproval {
                filing,
                attachment_asset_id: attachment.asset_id,
                attachment_position: attachment.position,
                kind,
            };
            queue_attachment_filing(db, &job, true).await?;
        }
        if file_message {
            filings.push(filing);
        }
    }
    Ok(filings)
}

/// One valid document kind for every attachment still to file.
fn chosen_kinds(
    review: &ThreadReview,
    kinds: &[AttachmentKind],
) -> Result<Vec<AttachmentKind>, InboxError> {
    let mut chosen = Vec::new();
    for message in &review.messages {
        for attachment in &message.attachments {
            if attachment.state != ItemState::NotFiled {
                continue;
            }
            let kind = kinds
                .iter()
                .find(|kind| {
                    kind.message_id == message.message_id
                        && kind.position == attachment.position
                        && rules::kind::Kind::parse(&kind.kind)
                            .is_some_and(|kind| kind.valid_for(rules::kind::Lane::Asset))
                })
                .ok_or_else(|| {
                    InboxError::Invalid(format!(
                        "Choose a document kind for {}.",
                        attachment.filename
                    ))
                })?;
            chosen.push(kind.clone());
        }
    }
    Ok(chosen)
}

async fn record_approval(
    actor_id: Uuid,
    conversation: &Conversation,
    review: &ThreadReview,
    kinds: &[AttachmentKind],
) -> Result<(), InboxError> {
    let pg = crate::inbox::inbox_authority().await?;
    sqlx::query(
        "INSERT INTO inbox_thread_filing
             (id, conversation_id, project_id, approved_by, review_revision, items)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(conversation.id)
    .bind(review.project_id)
    .bind(actor_id)
    .bind(&review.revision)
    .bind(sqlx::types::Json(
        serde_json::json!({"messages": review.messages, "kinds": kinds}),
    ))
    .execute(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))?;
    Ok(())
}

/// Point the Message's triage row at the Project. `renew` always writes, so a
/// Message whose earlier filing failed gets a new review revision and with it
/// a new workflow; an attachment-only retry keeps the revision its job names.
async fn decide(
    db: &ApplicationStore,
    conversation: &Conversation,
    message_id: Uuid,
    project_id: Uuid,
    renew: bool,
) -> Result<InboxTriage, InboxError> {
    let Some(row) = find_for_message(db, message_id).await? else {
        let proposal = NewInboxTriage {
            message_id,
            firm_id: conversation.firm_id,
            suggested_project_id: Some(project_id),
            project_confidence: None,
            privilege: PrivilegeLabel::Uncertain,
            privilege_confidence: None,
            rationale: Some(CHOSEN_BY_LAWYER.into()),
            model_id: None,
            prompt_version: RULES_ONLY_PROMPT.into(),
            raw_output: None,
            disposition: TriageDisposition::NeedsHuman,
            labeled_example: false,
        };
        return record(db, &proposal).await;
    };
    let agrees = row.suggested_project_id == Some(project_id);
    if agrees && !renew {
        return Ok(row);
    }
    let decision = ReviewDecision {
        privilege: row.privilege,
        privilege_confidence: row.privilege_confidence,
        suggested_project_id: Some(project_id),
        project_confidence: row.project_confidence.filter(|_| agrees),
        rationale: row
            .rationale
            .filter(|_| agrees)
            .or_else(|| Some(CHOSEN_BY_LAWYER.into())),
        disposition: row.disposition,
        labeled_example: row.labeled_example || !agrees,
    };
    write_review_decision(db, row.id, decision).await
}

/// The Projects this Conversation's Messages are on, limited to those the
/// reader can see, with how much of the thread each one holds.
///
/// # Errors
///
/// Denies a reader without mailbox access and propagates store errors.
pub async fn progress(
    db: &ApplicationStore,
    actor_id: Uuid,
    conversation: &Conversation,
) -> Result<Vec<ThreadProgress>, InboxError> {
    let actor = crate::inbox::load_person(db, actor_id).await?;
    crate::inbox::require_mailbox_access(actor_id, conversation.id).await?;
    let mut filed = std::collections::BTreeSet::new();
    for message in crate::inbox::messages_for_reporting(db, conversation.id).await? {
        filed.extend(filed_projects(conversation, &message).await?);
    }
    let mut progress = Vec::new();
    for project_id in filed {
        if !crate::inbox::sees_project(db, actor.id, actor.role, project_id).await? {
            continue;
        }
        let messages = states(db, conversation, project_id).await?;
        let review = listed(db, conversation, project_id, messages).await?;
        progress.push(ThreadProgress {
            project: crate::projects::find_by_id(db, project_id)
                .await?
                .ok_or(InboxError::NotFound)?,
            on_file: review.on_file(),
            total: review
                .messages
                .iter()
                .map(|message| 1 + message.attachments.len())
                .sum(),
        });
    }
    Ok(progress)
}
