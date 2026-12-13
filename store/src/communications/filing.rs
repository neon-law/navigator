//! Compare one recorded provider Message with a Project's active Communications.

use super::Communication;
use crate::inbox::Message;
use serde::Serialize;
use uuid::Uuid;

/// The active filing evidence for one provider Message on the Project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Filed,
    Unfiled,
    Duplicate,
}

impl State {
    /// The label on a matter's Inbox thread.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Filed => "On file",
            Self::Unfiled => "Not yet filed",
            Self::Duplicate => "Duplicate filing",
        }
    }
}

/// IDs of active Communications corresponding to this Message. Pass only the
/// Communications visible on the Message's Project.
#[must_use]
pub fn matches(message: &Message, mailbox: &str, rows: &[Communication]) -> Vec<Uuid> {
    let inbox = format!("inbox:{}", message.id);
    rows.iter()
        .filter(|row| {
            row.retired_at.is_none()
                && (row.source_ref.as_deref() == Some(inbox.as_str())
                    || (row.direction == message.direction
                        && (message.communication_id == Some(row.id)
                            || message.provider_message_id.as_deref().is_some_and(
                                |provider_id| {
                                    [row.source_ref.as_deref(), row.gmail_source_ref.as_deref()]
                                        .into_iter()
                                        .flatten()
                                        .any(|source| {
                                            source.strip_prefix("eml:") == Some(provider_id)
                                                || gmail_matches(source, mailbox, provider_id)
                                        })
                                },
                            ))))
        })
        .map(|row| row.id)
        .collect()
}

/// Filing evidence is independent of Inbox read and delivery state.
#[must_use]
pub const fn state(count: usize) -> State {
    match count {
        0 => State::Unfiled,
        1 => State::Filed,
        _ => State::Duplicate,
    }
}

fn gmail_matches(source: &str, mailbox: &str, provider_id: &str) -> bool {
    let Some(reference) = source.strip_prefix("gmail:") else {
        return false;
    };
    if let Some((account, id)) = reference.split_once(':') {
        account.eq_ignore_ascii_case(mailbox) && id == provider_id
    } else {
        reference == provider_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gmail_identity_accepts_legacy_and_current_refs_without_crossing_mailboxes() {
        assert!(gmail_matches("gmail:same", "verified@example.test", "same"));
        assert!(gmail_matches(
            "gmail:Verified@example.test:same",
            "verified@example.test",
            "same"
        ));
        assert!(!gmail_matches(
            "gmail:other@example.test:same",
            "verified@example.test",
            "same"
        ));
        assert!(!gmail_matches(
            "outlook:same",
            "verified@example.test",
            "same"
        ));
    }
}
