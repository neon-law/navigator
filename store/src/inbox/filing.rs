//! Filing evidence shared by the Inbox reading pane and the Gmail archive action.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{inbox_authority, Conversation, InboxError, Message};
use crate::application_store::ApplicationStore;
use crate::assets::Asset;
use crate::communications;
use crate::persons::Role;
use crate::projects::Project;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilingStatus {
    NotFiled,
    AwaitingAttachments,
    Duplicate,
    OnFile,
    Archived,
}

impl FilingStatus {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NotFiled => "Not yet filed",
            Self::AwaitingAttachments => "Attachments still need filing",
            Self::Duplicate => "Duplicate filing",
            Self::OnFile => "On file",
            Self::Archived => "Archived in Gmail",
        }
    }
}

pub struct FilingEvidence {
    pub project: Project,
    pub original: Option<Asset>,
    pub attachments: Vec<Asset>,
}

pub struct MessageFiling {
    pub status: FilingStatus,
    pub evidence: Option<FilingEvidence>,
}

impl MessageFiling {
    fn without_evidence(status: FilingStatus) -> Self {
        Self {
            status,
            evidence: None,
        }
    }
}

/// Resolve evidence only in Projects the actor can see. A proposal can help
/// locate a filed original but cannot itself make the filing verified.
pub async fn message_filing(
    db: &ApplicationStore,
    actor: Uuid,
    role: Role,
    conversation: &Conversation,
    message: &Message,
) -> Result<MessageFiling, InboxError> {
    if message.conversation_id != conversation.id {
        return Err(InboxError::NotFound);
    }
    super::require_mailbox_access(actor, conversation.id).await?;
    let pg = inbox_authority().await?;
    let inbox_source = format!("inbox:{}", message.id);
    let mut targets: BTreeSet<Uuid> = sqlx::query_scalar::<_, Uuid>(
        "SELECT DISTINCT project_id FROM communication WHERE source_ref = $1 AND retired_at IS NULL",
    )
    .bind(&inbox_source)
    .fetch_all(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))?
    .into_iter().collect();
    targets.extend(conversation.project_id);
    if let Some(review) = crate::inbox_triage::find_for_message(db, message.id).await? {
        targets.extend(review.suggested_project_id);
    }

    let mut candidates = Vec::new();
    for target in targets {
        if !super::sees_project(db, actor, role, target).await? {
            continue;
        }
        let Some(project) = crate::projects::find_by_id(db, target)
            .await?
            .filter(|project| project.firm_id == Some(conversation.firm_id))
        else {
            continue;
        };
        let rows = communications::for_project(db, target).await?;
        let found = communications::filing::matches(message, &conversation.provider_account, &rows);
        candidates.extend(
            rows.into_iter()
                .filter(|row| found.contains(&row.id))
                .map(|row| (project.clone(), row)),
        );
    }
    let (project, receipt) = match candidates.as_slice() {
        [] => return Ok(MessageFiling::without_evidence(FilingStatus::NotFiled)),
        [candidate] => candidate,
        _ => return Ok(MessageFiling::without_evidence(FilingStatus::Duplicate)),
    };
    let original = if let Some(id) = receipt.asset_id {
        let Some(asset) = crate::assets::find_by_id(db, id)
            .await
            .map_err(|error| InboxError::Db(error.to_string()))?
            .filter(|asset| is_available(asset, project.id))
        else {
            return Ok(MessageFiling::without_evidence(FilingStatus::NotFiled));
        };
        Some(asset)
    } else if receipt.source_ref.as_deref() == Some(&inbox_source) {
        None
    } else {
        return Ok(MessageFiling::without_evidence(FilingStatus::NotFiled));
    };

    // Workflow filings use the internal Message UUID. Original-email filings
    // carry the provider Message-ID as attachment provenance.
    let origin = if original.is_some() {
        message
            .provider_message_id
            .as_deref()
            .unwrap_or_default()
            .to_string()
    } else {
        message.id.to_string()
    };
    let Some(attachments) =
        verified_attachments(db, conversation.firm_id, message.id, project.id, &origin).await?
    else {
        return Ok(MessageFiling::without_evidence(
            FilingStatus::AwaitingAttachments,
        ));
    };
    Ok(MessageFiling {
        status: if message.gmail_archived_at.is_some() {
            FilingStatus::Archived
        } else {
            FilingStatus::OnFile
        },
        evidence: Some(FilingEvidence {
            project: project.clone(),
            original,
            attachments,
        }),
    })
}

fn is_available(asset: &Asset, project: Uuid) -> bool {
    asset.project_id == Some(project) && asset.deleted_at.is_none() && asset.purged_at.is_none()
}

async fn verified_attachments(
    db: &ApplicationStore,
    firm: Uuid,
    message: Uuid,
    project: Uuid,
    origin: &str,
) -> Result<Option<Vec<Asset>>, InboxError> {
    let expected = super::message_assets(db, firm, message).await?;
    let filed = crate::assets::find_by_source_message_id(db, project, origin)
        .await
        .map_err(|error| InboxError::Db(error.to_string()))?;
    Ok(expected
        .into_iter()
        .map(|link| {
            filed
                .iter()
                .find(|asset| asset.sha256_hex == link.sha256 && is_available(asset, project))
                .cloned()
        })
        .collect())
}

pub struct GmailPersonalTarget {
    pub conversation: Conversation,
    pub mailbox: String,
    pub thread_id: String,
    pub messages: Vec<Message>,
}

/// Provider-side authority belongs to the currently verified personal mailbox
/// owner. An Inbox share delegates access to the copy held by Navigator.
pub async fn gmail_personal_target(
    db: &ApplicationStore,
    actor: Uuid,
    conversation: Uuid,
) -> Result<GmailPersonalTarget, InboxError> {
    let detail = super::intake_detail(db, actor, conversation).await?;
    let mailbox = super::mailboxes::visible_mailboxes(actor)
        .await?
        .into_iter()
        .find(|mailbox| {
            Some(mailbox.id) == detail.conversation.mailbox_id
                && mailbox.owner_person_id == Some(actor)
        })
        .ok_or(InboxError::NotFound)?;
    crate::persons::find_by_any_email(db, &mailbox.address)
        .await?
        .filter(|person| {
            person.id == actor && person.email_confirmed && person.role.is_lawyer_tier()
        })
        .ok_or(InboxError::NotFound)?;
    let thread_id = detail
        .conversation
        .provider_thread_ref
        .as_deref()
        .and_then(|reference| reference.strip_prefix("gmail:"))
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        })
        .ok_or(InboxError::NotFound)?
        .to_owned();
    Ok(GmailPersonalTarget {
        conversation: detail.conversation,
        mailbox: mailbox.address,
        thread_id,
        messages: detail.messages,
    })
}

/// Record only the exact Inbox Messages confirmed archived by Gmail.
pub async fn record_gmail_archive(
    actor: Uuid,
    conversation: Uuid,
    messages: &[Uuid],
) -> Result<(), InboxError> {
    let pg = inbox_authority().await?;
    let result = sqlx::query(
        "UPDATE message m SET gmail_archived_at = COALESCE(m.gmail_archived_at, now())
         FROM inbox_conversation c JOIN inbox_mailbox b ON b.id = c.mailbox_id
         WHERE m.conversation_id = c.id AND c.id = $1 AND b.owner_person_id = $2
           AND inbox_mailbox_visible(c, $2) AND m.id = ANY($3)",
    )
    .bind(conversation)
    .bind(actor)
    .bind(messages)
    .execute(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))?;
    if result.rows_affected() != messages.len() as u64 {
        return Err(InboxError::NotFound);
    }
    Ok(())
}
