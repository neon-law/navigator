//! The Mark complete action a Deadline reminder's Slack button carries (LAW-714).
//!
//! Shared by the reminder that renders the button (in the workflows-service
//! worker) and the portal door that receives the confirmed click, so the
//! action id and the value's wire shape cannot drift between them.

use serde::{Deserialize, Serialize};

/// The Block Kit action id the portal's Slack interactivity door dispatches on.
pub const COMPLETE_ACTION_ID: &str = "deadline_complete";

/// The Mark complete button's payload, carried in the action value so a
/// confirmed click names exactly the reminder it arrived on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteAction {
    pub project_id: uuid::Uuid,
    pub deadline_id: uuid::Uuid,
    /// The Deadline row's `updated_at` when the reminder was posted. Any
    /// later write — a move, a completion, a reopen — changes it, so an
    /// older reminder can no longer act.
    pub revision: String,
}

/// The action value Slack round-trips in one string field. `|` separates the
/// parts because an `updated_at` stamp contains `:` and `-` but never `|`.
#[must_use]
pub fn complete_action_value(action: &CompleteAction) -> String {
    format!(
        "{COMPLETE_ACTION_ID}|{}|{}|{}",
        action.project_id, action.deadline_id, action.revision
    )
}

/// The inverse of [`complete_action_value`]. `None` for any string that is
/// not a Mark complete action value.
#[must_use]
pub fn parse_complete_action_value(value: &str) -> Option<CompleteAction> {
    let rest = value.strip_prefix(&format!("{COMPLETE_ACTION_ID}|"))?;
    let (project_id, rest) = rest.split_once('|')?;
    let (deadline_id, revision) = rest.split_once('|')?;
    Some(CompleteAction {
        project_id: project_id.parse().ok()?,
        deadline_id: deadline_id.parse().ok()?,
        revision: revision.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn the_action_value_round_trips() {
        let action = CompleteAction {
            project_id: Uuid::now_v7(),
            deadline_id: Uuid::now_v7(),
            revision: "2026-12-12T18:00:00.123456Z".to_string(),
        };
        let parsed = parse_complete_action_value(&complete_action_value(&action))
            .expect("the value parses back");
        assert_eq!(parsed, action);
    }

    #[test]
    fn a_revision_with_separators_cannot_ambiguate_the_value() {
        let action = CompleteAction {
            project_id: Uuid::now_v7(),
            deadline_id: Uuid::now_v7(),
            // An `updated_at` stamp contains `:`, `-`, and `.` — never `|`.
            revision: "2026-12-12T18:00:00.123456Z".to_string(),
        };
        let value = complete_action_value(&action);
        assert_eq!(value.split('|').count(), 4);
        assert!(parse_complete_action_value("deadline_complete").is_none());
        assert!(parse_complete_action_value("deadline_complete|x|y|z").is_none());
    }
}
