use std::collections::BTreeMap;

use chrono::{NaiveDate, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    adopt_filing_rule, claim_rows, insert_evidence, lock_project, plan_case_closed, read_evidence,
    update_snapshot, Change, Claim, ClaimError, ClaimState, Event, FilingStatus, PlanLink,
    PostgresDb, Stage,
};

/// Consolidate work already included in one provider filing. The existing
/// claim owns the reference and payment history, and each work entry keeps
/// its own authorization, time and evidence.
pub(super) async fn record(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    actor: Uuid,
    timezone: chrono_tz::Tz,
    change: Change,
) -> Result<Claim, ClaimError> {
    let Event::GroupSubmission {
        provider_reference,
        claimed_cents,
        allocations,
    } = &change.event
    else {
        return Err(ClaimError::Invalid("expected a grouped submission"));
    };
    let mut reference = change.event.reference()?;
    let on = change.occurred_on;
    if on > Utc::now().date_naive() {
        return Err(ClaimError::Invalid("event date is in the future"));
    }
    let primary_allocation = check_allocations(allocations, change.claim_id, *claimed_cents)?;
    let mut tx = pg.pool().begin().await?;
    let link = lock_project(&mut tx, project, firm).await?;
    let mut rows = claim_rows(&mut tx, project, firm)
        .await?
        .into_iter()
        .map(|(row, _)| (row.0, Claim::from(row)))
        .collect::<BTreeMap<_, _>>();
    let mut primary = rows.remove(&change.claim_id).ok_or(ClaimError::NotFound)?;
    read_evidence(&mut tx, &mut primary).await?;
    if let Some(evidence) = primary.evidence.iter().find(|item| {
        item.id == change.event_id || matches!(item.event.0, Event::GroupSubmission { .. })
    }) {
        if evidence.occurred_on == on && evidence.event.0 == change.event {
            return Ok(primary);
        }
        return Err(ClaimError::Duplicate);
    }
    check_primary(
        &primary,
        provider_reference,
        on,
        primary_allocation,
        *claimed_cents,
    )?;
    if primary.state.provider_reference.is_some() {
        // The first filing already reserved this reference to the same claim.
        reference = None;
    } else {
        check_prepared(&mut tx, &link, &mut primary, on).await?;
    }
    for (&id, &cents) in allocations.iter().filter(|(id, _)| **id != primary.id) {
        let mut member = rows.remove(&id).ok_or(ClaimError::NotFound)?;
        if (member.legal_plan_id, &member.plan_case_number)
            != (primary.legal_plan_id, &primary.plan_case_number)
        {
            return Err(ClaimError::Invalid("group work from one plan case"));
        }
        check_work(&member.state, on, cents)?;
        check_prepared(&mut tx, &link, &mut member, on).await?;
        member.state.stage = Stage::Grouped;
        member.state.grouped_into = Some(primary.id);
        member.state.grouped_allocation_cents = Some(cents);
        persist_filing(&mut tx, &member, timezone).await?;
        insert_evidence(
            &mut tx,
            &member,
            actor,
            Change {
                claim_id: id,
                event_id: Uuid::new_v4(),
                occurred_on: on,
                event: Event::GroupedInto {
                    claim_id: primary.id,
                },
            },
            None,
        )
        .await?;
    }
    primary.state.stage = Stage::Submitted;
    primary
        .state
        .provider_reference
        .get_or_insert_with(|| provider_reference.clone());
    primary.state.submitted_on = Some(on);
    primary.state.claimed_cents = Some(*claimed_cents);
    primary.state.grouped_allocations = allocations.clone();
    persist_filing(&mut tx, &primary, timezone).await?;
    insert_evidence(&mut tx, &primary, actor, change, reference).await?;
    read_evidence(&mut tx, &mut primary).await?;
    tx.commit().await?;
    Ok(primary)
}

fn check_allocations(
    allocations: &BTreeMap<Uuid, i32>,
    primary: Uuid,
    total: i32,
) -> Result<i32, ClaimError> {
    const INVALID: ClaimError = ClaimError::Invalid(
        "allocate the full filed amount across at least two entries including the primary claim",
    );
    let sum = allocations.values().try_fold(0i32, |subtotal, &cents| {
        (cents > 0).then(|| subtotal.checked_add(cents)).flatten()
    });
    if allocations.len() < 2 || sum != Some(total) {
        return Err(INVALID);
    }
    allocations.get(&primary).copied().ok_or(INVALID)
}

fn check_primary(
    claim: &Claim,
    reference: &str,
    on: NaiveDate,
    allocation: i32,
    total: i32,
) -> Result<(), ClaimError> {
    if claim.plan_case_number.eq_ignore_ascii_case(reference) {
        return Err(ClaimError::Invalid(
            "a claim reference must identify the filing, not the plan case",
        ));
    }
    check_work(&claim.state, on, allocation)?;
    if claim.state.stage == Stage::Prepared {
        return Ok(());
    }
    if claim.state.stage == Stage::Submitted
        && claim.state.submitted_on == Some(on)
        && claim.state.net_cents == 0
        && claim
            .state
            .provider_reference
            .as_deref()
            .is_some_and(|saved| saved.eq_ignore_ascii_case(reference))
        && claim
            .state
            .claimed_cents
            .is_none_or(|cents| cents == allocation || cents == total)
    {
        return Ok(());
    }
    Err(ClaimError::Invalid(
        "use a prepared primary claim or its existing filing before provider decision or payment",
    ))
}

fn check_work(state: &ClaimState, on: NaiveDate, allocation: i32) -> Result<(), ClaimError> {
    if state.work.performed_on > on
        || state
            .work
            .estimate()?
            .is_none_or(|max| i64::from(allocation) > max)
    {
        return Err(ClaimError::Invalid(
            "the filing date and allocation must match each entry's verified work",
        ));
    }
    Ok(())
}

async fn check_prepared(
    tx: &mut Transaction<'_, Postgres>,
    link: &PlanLink,
    claim: &mut Claim,
    on: NaiveDate,
) -> Result<(), ClaimError> {
    if claim.state.stage != Stage::Prepared {
        return Err(ClaimError::Invalid(
            "each additional work entry must be prepared",
        ));
    }
    adopt_filing_rule(tx, claim).await?;
    let filing = claim
        .state
        .filing(None, plan_case_closed(link, claim), on)?;
    if filing.status != FilingStatus::Ready {
        return Err(ClaimError::Invalid(
            "each entry must be eligible on the verified filing date",
        ));
    }
    claim.state.filing_due_on = filing.due_on;
    Ok(())
}

async fn persist_filing(
    tx: &mut Transaction<'_, Postgres>,
    claim: &Claim,
    timezone: chrono_tz::Tz,
) -> Result<(), ClaimError> {
    if claim.state.filing_rule.is_some() {
        let due_on = claim
            .state
            .filing_due_on
            .map(|date| crate::project_deadlines::DueOn {
                date,
                timezone,
                cutoff: None,
            });
        crate::project_deadlines::record_claim_filing(tx, claim.project_id, claim.id, due_on, true)
            .await?;
    }
    update_snapshot(tx, claim).await
}
