//! The provider's original submission confirmation, filed on the claim
//! (LAW-664).
//!
//! The lawyer submits the claim in the provider's portal or by email; the
//! confirmation arrives as an email, a downloaded file, or a browser-only
//! page the lawyer saves. Filing it records the submission when the claim
//! has none, matches it when the claim has one, and links the original as an
//! internal Project document. Submission, approval, and payment stay
//! separate events.
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;

use super::{claim_rows, record_change, Change, Claim, ClaimError, ClaimState, Event, Uuid};
use crate::postgres::PostgresDb;

/// The confirmation's facts, as the lawyer read them from the original.
#[derive(Debug, Clone)]
pub struct Receipt {
    pub provider_reference: String,
    pub filed_on: NaiveDate,
    pub filed_cents: Option<i32>,
    /// The confirmation email's message id, when it arrived by email.
    pub message_id: Option<String>,
}

/// The filing Deadline as it stands after the receipt.
#[derive(Debug, Clone, Serialize)]
pub struct DeadlineStatus {
    pub status: String,
    pub due_at: DateTime<Utc>,
}

/// What the lawyer reads back after filing.
#[derive(Debug, Serialize)]
pub struct Filed {
    pub claim: Claim,
    pub receipt_asset_id: Uuid,
    /// `true` when an earlier filing of this receipt was returned unchanged.
    pub reused: bool,
    pub filing_deadline: Option<DeadlineStatus>,
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// The claim's current state, or [`ClaimError::NotFound`].
async fn current(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    claim: Uuid,
) -> Result<(ClaimState, Vec<Event>), ClaimError> {
    let mut connection = pg.pool().acquire().await?;
    let state = claim_rows(&mut connection, project, firm)
        .await?
        .into_iter()
        .find(|((id, ..), _)| *id == claim)
        .map(|((.., state), _)| state.0)
        .ok_or(ClaimError::NotFound)?;
    let events: Vec<sqlx::types::Json<Event>> = sqlx::query_scalar(
        "SELECT event FROM legal_plan_claim_event WHERE claim_id=$1 ORDER BY recorded_at, id",
    )
    .bind(claim)
    .fetch_all(&mut *connection)
    .await?;
    Ok((state, events.into_iter().map(|event| event.0).collect()))
}

/// The receipt already filed on `claim` for this provider reference or
/// confirmation message, if any. A retry reuses it instead of filing new bytes.
///
/// # Errors
/// [`ClaimError::NotFound`] outside the Project and Firm.
pub async fn existing(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    claim: Uuid,
    receipt: &Receipt,
) -> Result<Option<Uuid>, ClaimError> {
    let (_, events) = current(pg, project, firm, claim).await?;
    Ok(events.iter().find_map(|event| match event {
        Event::ReceiptFiled {
            asset_id,
            provider_reference,
            message_id,
            ..
        } if same(provider_reference, &receipt.provider_reference)
            || message_id
                .as_deref()
                .zip(receipt.message_id.as_deref())
                .is_some_and(|(a, b)| same(a, b)) =>
        {
            Some(*asset_id)
        }
        _ => None,
    }))
}

/// Check the receipt against the claim before any document is filed.
///
/// # Errors
/// [`ClaimError::Invalid`] when the receipt names another filing, date, or
/// amount, or the claim is not ready to be filed.
pub async fn check(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    claim: Uuid,
    receipt: &Receipt,
) -> Result<(), ClaimError> {
    let (state, _) = current(pg, project, firm, claim).await?;
    mismatch(&state, receipt).map_or(Ok(()), |error| Err(ClaimError::Invalid(error)))
}

fn mismatch(state: &ClaimState, receipt: &Receipt) -> Option<&'static str> {
    if state.grouped_into.is_some() {
        return Some("file the receipt on the claim that includes this work");
    }
    if receipt.provider_reference.trim().is_empty() {
        return Some("enter the provider reference shown on the confirmation");
    }
    if let Some(reference) = &state.provider_reference {
        if !same(reference, &receipt.provider_reference) {
            return Some("the confirmation's provider reference does not match the claim's");
        }
    }
    if state
        .submitted_on
        .is_some_and(|submitted| submitted != receipt.filed_on)
    {
        return Some("the confirmation's filed date does not match the recorded submission");
    }
    if let (Some(claimed), Some(filed)) = (state.claimed_cents, receipt.filed_cents) {
        if claimed != filed {
            return Some("the confirmation's filed amount does not match the recorded submission");
        }
    }
    None
}

/// One event id per (step, claim, provider reference), so a retry replays it.
pub(super) fn event_key(key: &str) -> Uuid {
    let digest = <sha2::Sha256 as sha2::Digest>::digest(key);
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_random_bytes(bytes).into_uuid()
}

/// Record the submission the receipt proves, then link the receipt.
/// Every step is keyed, so a retry after a partial write resumes without a
/// second claim event.
///
/// # Errors
/// [`ClaimError`] for a mismatch, a claim not yet prepared, or storage.
#[allow(clippy::too_many_arguments)] // The claim's scope, actor, and the filed document.
pub async fn file(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    actor: Uuid,
    timezone: chrono_tz::Tz,
    claim: Uuid,
    receipt: Receipt,
    (asset_id, sha256): (Uuid, &str),
) -> Result<Filed, ClaimError> {
    let (state, _) = current(pg, project, firm, claim).await?;
    if let Some(error) = mismatch(&state, &receipt) {
        return Err(ClaimError::Invalid(error));
    }
    let reference = receipt.provider_reference.trim().to_owned();
    let key = reference.to_ascii_lowercase();
    let change = |label: &str, on: NaiveDate, event: Event| Change {
        claim_id: claim,
        event_id: event_key(&format!("receipt:{label}:{claim}:{key}")),
        occurred_on: on,
        event,
    };
    if state.submitted_on.is_none() {
        let submission = Event::Submission {
            provider_reference: Some(reference.clone()),
            sent_message_id: None,
            claimed_cents: receipt.filed_cents,
        };
        record_change(
            pg,
            project,
            firm,
            actor,
            timezone,
            change("submission", receipt.filed_on, submission),
        )
        .await?;
    } else if state.provider_reference.is_none() {
        let answered = Event::ProviderReference {
            provider_reference: reference.clone(),
        };
        record_change(
            pg,
            project,
            firm,
            actor,
            timezone,
            change("reference", receipt.filed_on, answered),
        )
        .await?;
    }
    let linked = Event::ReceiptFiled {
        asset_id,
        sha256: sha256.to_owned(),
        provider_reference: reference.clone(),
        message_id: receipt.message_id.map(|id| id.trim().to_owned()),
    };
    let claim_row = record_change(
        pg,
        project,
        firm,
        actor,
        timezone,
        change("receipt", receipt.filed_on, linked),
    )
    .await?;
    Ok(Filed {
        claim: claim_row,
        receipt_asset_id: asset_id,
        reused: false,
        filing_deadline: deadline(pg, project, claim).await?,
    })
}

/// Read back a receipt filed earlier.
///
/// # Errors
/// [`ClaimError::NotFound`] outside the Project and Firm.
pub async fn read_back(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    claim: Uuid,
    asset_id: Uuid,
) -> Result<Filed, ClaimError> {
    let claim_row = super::list(pg, project, firm)
        .await?
        .into_iter()
        .find(|row| row.id == claim)
        .ok_or(ClaimError::NotFound)?;
    Ok(Filed {
        claim: claim_row,
        receipt_asset_id: asset_id,
        reused: true,
        filing_deadline: deadline(pg, project, claim).await?,
    })
}

async fn deadline(
    pg: &PostgresDb,
    project: Uuid,
    claim: Uuid,
) -> Result<Option<DeadlineStatus>, ClaimError> {
    let row: Option<(String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT status, due_at FROM project_deadlines WHERE project_id=$1 AND replay_key=$2",
    )
    .bind(project)
    .bind(format!("legal-plan-claim:{claim}"))
    .fetch_optional(pg.pool())
    .await?;
    Ok(row.map(|(status, due_at)| DeadlineStatus { status, due_at }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan_claims::{Authorization, Service, Stage, Work};

    fn receipt(reference: &str, cents: Option<i32>) -> Receipt {
        Receipt {
            provider_reference: reference.into(),
            filed_on: "2026-11-02".parse().unwrap(),
            filed_cents: cents,
            message_id: None,
        }
    }

    fn submitted(reference: Option<&str>) -> ClaimState {
        let mut state = ClaimState::new(Work {
            service: Service::AragAdviceOnly,
            benefit: "SAMPLE".into(),
            performed_on: "2026-11-01".parse().unwrap(),
            attorney_minutes: Some(30),
            time_entry_ids: Vec::new(),
            authorization: Some(Authorization::FixedFee {
                reference: "sample-benefit".into(),
                cents: 8_000,
            }),
        });
        state.stage = Stage::Submitted;
        state.submitted_on = Some("2026-11-02".parse().unwrap());
        state.provider_reference = reference.map(str::to_owned);
        state.claimed_cents = Some(8_000);
        state
    }

    #[test]
    fn a_matching_confirmation_passes_and_case_does_not_matter() {
        assert_eq!(
            mismatch(
                &submitted(Some("SAMPLE-CLAIM")),
                &receipt("sample-claim", Some(8_000))
            ),
            None
        );
        assert_eq!(
            mismatch(&submitted(None), &receipt("sample-claim", None)),
            None
        );
    }

    #[test]
    fn a_confirmation_for_another_filing_date_or_amount_is_refused() {
        let state = submitted(Some("sample-claim"));
        assert!(mismatch(&state, &receipt("other-claim", None))
            .unwrap()
            .contains("reference"));
        assert!(mismatch(&state, &receipt("sample-claim", Some(7_000)))
            .unwrap()
            .contains("amount"));
        let mut late = receipt("sample-claim", None);
        late.filed_on = "2026-11-03".parse().unwrap();
        assert!(mismatch(&state, &late).unwrap().contains("date"));
        assert!(mismatch(&state, &receipt("  ", None)).is_some());
    }
}
