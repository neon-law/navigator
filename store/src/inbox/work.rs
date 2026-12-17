use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{inbox_authority, InboxError};

pub const RECEIPT_TAGS: &[&str] = &["Receipt", "Invoice", "Payment confirmation", "Court notice"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxWork {
    pub owner: Option<Uuid>,
    pub owner_name: Option<String>,
    pub receipt_tags: Vec<String>,
    pub needs_review: bool,
    pub review_revision: i64,
    /// Marked Done: hidden from the Inbox until a new inbound Message.
    pub done: bool,
    /// Hidden from the Inbox until this time, or until a new inbound Message.
    pub snoozed_until: Option<DateTime<Utc>>,
}

impl InboxWork {
    /// Snoozed now: the time is still ahead and the Conversation is not Done.
    #[must_use]
    pub fn snoozed_at(&self, now: DateTime<Utc>) -> bool {
        !self.done && self.snoozed_until.is_some_and(|until| until > now)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WorkChange {
    Assign {
        person_id: Option<Uuid>,
    },
    ReceiptTag {
        tag: String,
        enabled: bool,
    },
    Review {
        needs_review: bool,
        revision: i64,
    },
    /// Mark Done, or return to the Inbox. Either clears a snooze.
    Done {
        done: bool,
    },
    /// Hide until a time, or return now with `None`.
    Snooze {
        until: Option<DateTime<Utc>>,
    },
    /// Mark unread for the whole team, as a new Message would.
    MarkUnread,
}

pub(crate) fn recognize_receipt(subject: Option<&str>) -> Vec<&'static str> {
    let subject = subject.unwrap_or_default().to_ascii_lowercase();
    let rules = [
        ("receipt", "Receipt"),
        ("invoice", "Invoice"),
        ("payment confirmation", "Payment confirmation"),
        ("notice of electronic filing", "Court notice"),
    ];
    rules
        .into_iter()
        .filter_map(|(pattern, tag)| subject.contains(pattern).then_some(tag))
        .collect()
}

const CAN_WORK: &str = " AND EXISTS (
    SELECT 1 FROM person p WHERE p.id = $2 AND p.is_admitted
      AND (p.role = 'owner' OR (p.role IN ('admin', 'lawyer', 'clerk') AND EXISTS (
          SELECT 1 FROM person_firm_role m WHERE m.person_id = p.id AND m.firm_id = c.firm_id
            AND (c.mailbox_id IS NOT NULL OR m.membership = 'admin' OR m.is_principal OR m.intake_access))))
) AND inbox_mailbox_visible(c, $2)";

/// Change review work within the same mailbox admission decision as its list.
pub async fn update_work(
    actor: Uuid,
    conversation: Uuid,
    change: WorkChange,
) -> Result<(), InboxError> {
    let pg = inbox_authority().await?;
    let (change_sql, check) = match &change {
        WorkChange::Assign { .. } => (
            "work_owner_person_id = $3",
            " AND ($3::uuid IS NULL OR (inbox_mailbox_visible(c, $3) AND EXISTS (
                 SELECT 1 FROM person p JOIN person_firm_role f ON f.person_id = p.id
                 WHERE p.id = $3 AND p.is_admitted AND p.role IN ('owner', 'admin', 'lawyer', 'clerk')
                    AND f.firm_id = c.firm_id
                    AND (c.mailbox_id IS NOT NULL OR p.role = 'owner' OR f.membership = 'admin'
                        OR f.is_principal OR f.intake_access))))",
        ),
        WorkChange::ReceiptTag { tag, .. } => {
            if !RECEIPT_TAGS.contains(&tag.as_str()) {
                return Err(InboxError::Invalid("Choose an available receipt tag.".into()));
            }
            ("receipt_tags = CASE WHEN $4 THEN ARRAY(
                  SELECT DISTINCT tag FROM unnest(receipt_tags || ARRAY[$3::text]) tag ORDER BY tag
              ) ELSE array_remove(receipt_tags, $3) END, receipt_tags_overridden = true", "")
        }
        WorkChange::Review { .. } => ("needs_review = $3", " AND c.review_revision = $4"),
        WorkChange::Done { .. } => (
            "done_at = CASE WHEN $3 THEN now() END, snoozed_until = NULL",
            "",
        ),
        WorkChange::Snooze { until } => {
            if until.is_some_and(|until| until <= Utc::now()) {
                return Err(InboxError::Invalid("Choose a snooze time in the future.".into()));
            }
            ("snoozed_until = $3, done_at = NULL", "")
        }
        WorkChange::MarkUnread => ("unread = true", ""),
    };
    let sql = format!(
        "UPDATE inbox_conversation c SET {change_sql}, work_updated_by = $2, work_updated_at = now()
         WHERE c.id = $1{CAN_WORK}{check}"
    );
    let query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(conversation)
        .bind(actor);
    let query = match change {
        WorkChange::Assign { person_id } => query.bind(person_id),
        WorkChange::ReceiptTag { tag, enabled } => query.bind(tag).bind(enabled),
        WorkChange::Review {
            needs_review,
            revision,
        } => query.bind(needs_review).bind(revision),
        WorkChange::Done { done } => query.bind(done),
        WorkChange::Snooze { until } => query.bind(until),
        WorkChange::MarkUnread => query,
    };
    let changed = query
        .execute(pg.pool())
        .await
        .map_err(|error| InboxError::Db(error.to_string()))?;
    if changed.rows_affected() == 0 {
        return Err(InboxError::NotFound);
    }
    Ok(())
}
