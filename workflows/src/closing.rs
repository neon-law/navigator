//! Matter-close dispatch. A lawyer confirms delivery of the closing letter
//! to flip the bound Project to `closed`. The firm signature records the
//! firm's signature and does not close the Project.
//!
//! Callers wrap [`close_matter`] in a durable step so a replay reuses the outcome
//! rather than re-updating.

use uuid::Uuid;

use crate::spec::StateName;

/// Errors from closing a matter.
#[derive(Debug, thiserror::Error)]
pub enum CloseError {
    #[error("database: {0}")]
    Db(String),
}

impl From<String> for CloseError {
    fn from(message: String) -> Self {
        Self::Db(message)
    }
}

/// Firm signature does not close the Project. Delivery confirmation does,
/// through [`close_matter`], so leaving a workflow state never closes it.
#[must_use]
pub fn closes_matter(_state: &StateName) -> bool {
    false
}

/// Flip the matter `notation_id` belongs to from `open` to `closed` when a
/// lawyer confirms delivery. Callers wrap it in a durable step. Idempotent and
/// monotonic — see [`store::projects::close_for_notation`].
pub async fn close_matter(
    application_store: &store::application_store::ApplicationStore,
    notation_id: Uuid,
) -> Result<(), CloseError> {
    store::projects::close_for_notation(application_store, notation_id, None).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::closes_matter;
    use crate::spec::StateName;

    #[test]
    fn firm_signature_does_not_close_the_matter() {
        assert!(!closes_matter(&StateName::from(
            "firm_signature__closing_letter"
        )));
        assert!(!closes_matter(&StateName::from("firm_signature")));
        assert!(!closes_matter(&StateName::from("client_signature")));
        assert!(!closes_matter(&StateName::from("lawyer_review")));
        assert!(!closes_matter(&StateName::end()));
    }
}
