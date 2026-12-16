//! The daily Notation draft reset: which rows count as a draft, and the one
//! delete that removes a draft together with everything that hangs off it.
//!
//! # The draft predicate lives here, in one function
//!
//! The daily reset deletes Notation drafts created before its cutoff.
//! A Notation is a draft when all three hold:
//!
//! 1. its `state` ranks **below** `lawyer_review` on
//!    [`crate::notations`]' progress table — `BEGIN` or `intake_persisted`
//!    (an unrecognised state is **not** a draft: the table ranks it beside
//!    intake without asserting an order it cannot back, and a reset must
//!    never guess);
//! 2. it has no [`crate::notation_documents`] identity — a Word package has
//!    never been imported against it — and no rendered PDF under its
//!    `notations/<id>/` storage prefix; and
//! 3. no [`crate::signatures`] row names it.
//!
//! The reset clears stored [`crate::notation_drafts`] previews separately.
//!
//! # The PostgreSQL delete is a transaction and re-checks the predicate
//!
//! PostgreSQL re-checks the draft predicate and automatic reset cutoff under
//! a lock. One transaction removes the Notation and its dependents. A retry
//! skips a Notation that has already been deleted.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::notations::{progress_rank, TABLE as NOTATION_TABLE};
use crate::postgres::matter;

/// Errors from the reset's reads and deletes.
#[derive(Debug, thiserror::Error)]
pub enum NotationResetError {
    #[error("PostgreSQL draft operation failed")]
    Postgres(#[from] sqlx::Error),
    #[error(transparent)]
    Authority(#[from] matter::MatterAuthorityError),
    #[error("notation: {0}")]
    Notation(#[from] crate::notations::NotationError),
}

/// Whether a Notation in `state`, with or without a document and a
/// signature, is a draft the daily reset may delete.
///
/// The one definition. `has_document` is true when a `notation_document`
/// identity or a rendered PDF exists for the Notation; `has_signature` when
/// any `signature` row names it, whatever its state.
#[must_use]
pub fn is_draft(state: &str, has_document: bool, has_signature: bool) -> bool {
    is_draft_state(state) && !has_document && !has_signature
}

/// The state half of [`is_draft`]: below `lawyer_review` on the progress
/// table, and one of the two states the table actually names there.
fn is_draft_state(state: &str) -> bool {
    let prefix = state.split_once("__").map_or(state, |(prefix, _)| prefix);
    matches!(prefix, "BEGIN" | "intake_persisted")
        && progress_rank(state) < progress_rank("lawyer_review")
}

/// What [`delete_draft`] did with one Notation id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResetOutcome {
    /// The draft and its dependents were deleted.
    Deleted,
    /// No such Notation: a rerun after a crash, or a concurrent delete.
    AlreadyGone,
    /// The Notation fails the draft predicate or the reset cutoff.
    Kept,
}

/// Notation drafts created strictly before the reset cutoff. Ids only.
///
/// # Errors
///
/// [`NotationResetError`] when a read fails.
pub async fn list_drafts(
    db: &ApplicationStore,
    cutoff: DateTime<Utc>,
) -> Result<Vec<Uuid>, NotationResetError> {
    let mut drafts = Vec::new();
    for notation in crate::notations::list_all(db).await? {
        if notation.inserted_at >= cutoff || !is_draft_state(&notation.state) {
            continue;
        }
        if draft_facts(db, notation.id, &notation.state).await? {
            drafts.push(notation.id);
        }
    }
    Ok(drafts)
}

/// Every stored preview draft id, live or expired. Ids only.
///
/// # Errors
///
/// [`NotationResetError`] when the read fails.
pub async fn list_preview_drafts(_db: &ApplicationStore) -> Result<Vec<Uuid>, NotationResetError> {
    let pg = matter::authority().await?;
    Ok(
        sqlx::query_scalar("SELECT id FROM notation_draft ORDER BY id")
            .fetch_all(pg.pool())
            .await?,
    )
}

/// Apply [`is_draft`] to the live rows for one Notation.
async fn draft_facts(
    _db: &ApplicationStore,
    notation_id: Uuid,
    state: &str,
) -> Result<bool, NotationResetError> {
    let (document, signature) = {
        let pg = matter::authority_for(NOTATION_TABLE).await?;
        crate::postgres::notations::draft_facts(&pg, notation_id).await?
    };
    Ok(is_draft(state, document, signature))
}

/// Delete one draft Notation with its dependents, in one transaction, after
/// re-checking [`is_draft`] against the live rows.
///
/// # Errors
///
/// [`NotationResetError`] when a read or the delete fails. A missing
/// Notation is [`ResetOutcome::AlreadyGone`], not an error.
pub async fn delete_draft(
    _db: &ApplicationStore,
    id: Uuid,
) -> Result<ResetOutcome, NotationResetError> {
    let pg = matter::authority_for(NOTATION_TABLE).await?;
    Ok(crate::postgres::notations::delete_draft(&pg, id).await?)
}

/// Delete a Notation only if it is still a draft created before the reset cutoff.
///
/// # Errors
/// [`NotationResetError`] when a read or the delete fails.
pub async fn delete_draft_before(
    _db: &ApplicationStore,
    id: Uuid,
    cutoff: DateTime<Utc>,
) -> Result<ResetOutcome, NotationResetError> {
    let pg = matter::authority_for(NOTATION_TABLE).await?;
    Ok(crate::postgres::notations::delete_draft_with_cutoff(&pg, id, Some(cutoff)).await?)
}

/// Delete one stored preview draft. Deleting a missing row is a no-op.
///
/// # Errors
///
/// [`NotationResetError`] when the delete fails.
pub async fn delete_preview_draft(
    _db: &ApplicationStore,
    id: Uuid,
) -> Result<(), NotationResetError> {
    let pg = matter::authority().await?;
    matter::delete(
        &pg,
        crate::notation_drafts::TABLE,
        serde_json::json!({"id": id}),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_draft;
    use crate::notations::progress_rank;

    #[test]
    fn only_the_two_states_below_lawyer_review_are_drafts() {
        assert!(is_draft("BEGIN", false, false));
        assert!(is_draft("intake_persisted", false, false));
        assert!(is_draft("intake_persisted__client", false, false));
        for state in [
            "lawyer_review",
            "lawyer_review__pending",
            "reask",
            "client_review",
            "generate_pdf__pending",
            "sent_for_signature__pending",
            "client_signature",
            "notarization",
            "e_filing",
            "END",
        ] {
            assert!(!is_draft(state, false, false), "{state} is past draft");
        }
    }

    #[test]
    fn an_unrecognised_state_is_never_a_draft_even_though_it_ranks_beside_intake() {
        assert_eq!(
            progress_rank("some_future_step"),
            progress_rank("intake_persisted"),
            "the progress table parks an unknown prefix beside intake"
        );
        assert!(!is_draft("some_future_step", false, false));
        assert!(!is_draft("", false, false));
    }

    #[test]
    fn a_document_or_a_signature_takes_a_notation_out_of_draft() {
        assert!(!is_draft("BEGIN", true, false));
        assert!(!is_draft("BEGIN", false, true));
        assert!(!is_draft("intake_persisted", true, true));
    }

    #[test]
    fn the_predicate_agrees_with_the_progress_table() {
        for state in ["BEGIN", "intake_persisted"] {
            assert!(progress_rank(state) < progress_rank("lawyer_review"));
            assert!(is_draft(state, false, false));
        }
    }
}
