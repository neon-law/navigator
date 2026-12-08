//! Stores time submitted for lawyer review.
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use sqlx::Row;
use uuid::Uuid;

use crate::{
    postgres::PostgresDb,
    time_entries::{self, NewTimeEntry, TimeEntryError, TimeEntrySource},
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Annotation {
    pub id: Uuid,
    pub change_id: String,
    pub commit_id: String,
    pub tenths: i32,
    pub performed_on: NaiveDate,
}

pub struct Pending {
    pub id: Uuid,
    pub attorney_id: Uuid,
    pub change_id: String,
    pub commit_id: String,
    pub tenths: i32,
    pub performed_on: NaiveDate,
}

/// Identical replays and rebases retain the originally attested commit.
/// A copied UUID, changed time, or second annotation for a change requires correction.
pub async fn stage(
    pg: &PostgresDb,
    project: Uuid,
    actor: Uuid,
    a: &Annotation,
) -> Result<(), TimeEntryError> {
    if a.id.is_nil()
        || a.change_id.len() != 32
        || !a.change_id.bytes().all(|b| (b'k'..=b'z').contains(&b))
        || !matches!(a.commit_id.len(), 40 | 64)
        || !a
            .commit_id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || !(1..=240).contains(&a.tenths)
        || a.performed_on > Utc::now().date_naive()
    {
        return Err(TimeEntryError::Invalid("billing annotation"));
    }
    let mut tx = pg.0.begin().await?;
    sqlx::query("INSERT INTO billing_annotation(id,project_id,attorney_id,change_id,commit_id,tenths,performed_on)
        VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING")
        .bind(a.id).bind(project).bind(actor).bind(&a.change_id).bind(&a.commit_id).bind(a.tenths).bind(a.performed_on)
        .execute(&mut *tx).await?;
    let matches = sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM billing_annotation
        WHERE id=$1 AND project_id=$2 AND attorney_id=$3 AND change_id=$4 AND tenths=$5 AND performed_on=$6)")
        .bind(a.id).bind(project).bind(actor).bind(&a.change_id).bind(a.tenths).bind(a.performed_on)
        .fetch_one(&mut *tx).await?;
    if !matches {
        return Err(TimeEntryError::Conflict);
    }
    tx.commit().await?;
    Ok(())
}

pub async fn pending(pg: &PostgresDb, project: Uuid) -> Result<Vec<Pending>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id,attorney_id,change_id,commit_id,tenths,performed_on FROM billing_annotation
        WHERE project_id=$1 AND reviewed_at IS NULL ORDER BY performed_on,staged_at,id",
    )
    .bind(project)
    .fetch_all(&pg.0)
    .await?;
    Ok(rows
        .iter()
        .map(|r| Pending {
            id: r.get("id"),
            attorney_id: r.get("attorney_id"),
            change_id: r.get("change_id"),
            commit_id: r.get("commit_id"),
            tenths: r.get("tenths"),
            performed_on: r.get("performed_on"),
        })
        .collect())
}

pub(crate) async fn pending_for_billing(
    connection: &mut sqlx::PgConnection,
    project_id: Uuid,
    attorney_id: Option<Uuid>,
) -> Result<Vec<(Uuid, Uuid, String, i32, NaiveDate)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,attorney_id,change_id,tenths,performed_on FROM billing_annotation
         WHERE project_id=$1 AND ($2::uuid IS NULL OR attorney_id=$2) AND reviewed_at IS NULL",
    )
    .bind(project_id)
    .bind(attorney_id)
    .fetch_all(connection)
    .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Bill,
    PlanClaim,
    NoCharge,
    Deny,
}

/// Approval and its Time Entry commit together, including the attorney's invoice wording.
pub async fn review(
    pg: &PostgresDb,
    project: Uuid,
    actor: Uuid,
    id: Uuid,
    decision: Decision,
    note: &str,
) -> Result<(), TimeEntryError> {
    review_with_claim(pg, project, actor, id, decision, note, None).await
}

/// Review staged time with an explicit Legal Plan Claim selection.
pub async fn review_with_claim(
    pg: &PostgresDb,
    project: Uuid,
    actor: Uuid,
    id: Uuid,
    decision: Decision,
    note: &str,
    claim_id: Option<Uuid>,
) -> Result<(), TimeEntryError> {
    review_annotation(pg, project, actor, id, decision, note, claim_id, None).await
}

/// Enter staged time at once as the author's own billable Time Entry, worded as the change describes it (Nick and
/// Waleed, 2026-12-07: time a lawyer commits is entered in one step, editable until invoiced). Time that cannot be
/// entered as it stands, because there is no wording or no rate to price it at, stays pending for review: returns
/// `false`.
///
/// # Errors
/// A database failure, or a refusal other than missing information.
pub async fn enter(
    pg: &PostgresDb,
    project: Uuid,
    author: Uuid,
    id: Uuid,
    narrative: Option<&str>,
) -> Result<bool, TimeEntryError> {
    let Some(narrative) = narrative.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(false);
    };
    // A replay of time already entered or reviewed changes nothing.
    if !is_pending(pg, project, id).await? {
        return Ok(false);
    }
    match review(pg, project, author, id, Decision::Bill, narrative).await {
        Ok(()) => Ok(true),
        Err(TimeEntryError::Invalid(reason)) => {
            tracing::info!(%project, %id, reason, "staged time left for review");
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Whether `id` names staged time still awaiting review on `project`.
pub(crate) async fn is_pending(
    pg: &PostgresDb,
    project: Uuid,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM billing_annotation WHERE project_id=$1 AND id=$2 AND reviewed_at IS NULL)",
    )
    .bind(project)
    .bind(id)
    .fetch_one(&pg.0)
    .await
}

/// The hourly rate billable work on `date` is priced at: the contingency
/// agreement's hourly fee, else the attorney's Fee Structure.
pub(crate) async fn billable_rate(
    pg: &PostgresDb,
    project: Uuid,
    attorney: Uuid,
    date: NaiveDate,
) -> Result<i32, TimeEntryError> {
    match crate::contingency_terms::resolve_unchecked(pg, project, date)
        .await
        .map_err(|_| TimeEntryError::Invalid("contingency terms unavailable"))?
    {
        Some(term) => term.rate_cents_per_hour.ok_or(TimeEntryError::Invalid(
            "contingency agreement has no hourly fee",
        )),
        None => crate::attorney_rates::resolve_hourly_rate_cents(pg, attorney, project, date)
            .await
            .map_err(|_| TimeEntryError::Invalid("hourly rate unavailable"))?
            .ok_or(TimeEntryError::Invalid("missing hourly rate")),
    }
}

/// Price and record one block of reviewed work inside the caller's
/// transaction: billable at the resolved rate, no charge at zero, or linked
/// to a Legal Plan Claim at the claim's verified rate.
#[allow(clippy::too_many_arguments)] // One reviewed block of work and its decision.
pub(crate) async fn record_reviewed_time(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
    actor: Uuid,
    attorney: Uuid,
    date: NaiveDate,
    minutes: i32,
    note: &str,
    decision: Decision,
    rate: i32,
    claim_id: Option<Uuid>,
    source: TimeEntrySource,
    activity: Option<&str>,
) -> Result<Option<Uuid>, TimeEntryError> {
    let mut rate = rate;
    let claim = if matches!(decision, Decision::PlanClaim) {
        let claim_id = claim_id.ok_or(TimeEntryError::Invalid("select a legal plan claim"))?;
        let (claim, claim_rate) =
            crate::plan_claims::for_annotation(tx, project, claim_id, date, minutes).await?;
        rate = claim_rate;
        Some(claim)
    } else {
        None
    };
    if matches!(decision, Decision::Deny) {
        return Ok(None);
    }
    let entry = time_entries::create_in_transaction(
        tx,
        project,
        actor,
        &NewTimeEntry {
            attorney_id: attorney,
            performed_on: date,
            minutes,
            description: note.to_owned(),
            activity: activity.map(str::to_owned),
            billable: matches!(decision, Decision::Bill),
            rate_cents_per_hour: rate,
            source,
        },
    )
    .await?;
    if let Some(claim) = claim {
        crate::plan_claims::link_annotation(tx, claim, actor, entry, minutes).await?;
    }
    Ok(Some(entry))
}

/// Review staged time. `minutes` may lower the attested time, never raise it.
#[allow(clippy::too_many_arguments)] // The staged row, its decision, and the reviewer's corrections.
pub(crate) async fn review_annotation(
    pg: &PostgresDb,
    project: Uuid,
    actor: Uuid,
    id: Uuid,
    decision: Decision,
    note: &str,
    claim_id: Option<Uuid>,
    minutes: Option<i32>,
) -> Result<(), TimeEntryError> {
    let note = note.trim();
    if note.is_empty() || note.len() > 2000 {
        return Err(TimeEntryError::Invalid("review note"));
    }
    let source = sqlx::query("SELECT attorney_id,performed_on,tenths FROM billing_annotation WHERE project_id=$1 AND id=$2 AND reviewed_at IS NULL")
        .bind(project).bind(id).fetch_optional(&pg.0).await?.ok_or(TimeEntryError::Conflict)?;
    let attorney = source.get("attorney_id");
    let date = source.get("performed_on");
    let attested = source.get::<i32, _>("tenths") * 6;
    let minutes = match minutes {
        None => attested,
        Some(minutes) if (1..=attested).contains(&minutes) => minutes,
        Some(_) => {
            return Err(TimeEntryError::Invalid(
                "reviewed minutes must be between 1 and the staged time",
            ))
        }
    };
    let rate = if matches!(decision, Decision::Bill) {
        billable_rate(pg, project, attorney, date).await?
    } else {
        0
    };
    let mut tx = pg.0.begin().await?;
    let claimed = sqlx::query("SELECT id FROM billing_annotation WHERE project_id=$1 AND id=$2 AND reviewed_at IS NULL FOR UPDATE")
        .bind(project).bind(id).fetch_optional(&mut *tx).await?;
    if claimed.is_none() {
        return Err(TimeEntryError::Conflict);
    }
    let entry = record_reviewed_time(
        &mut tx,
        project,
        actor,
        attorney,
        date,
        minutes,
        note,
        decision,
        rate,
        claim_id,
        TimeEntrySource::Jujutsu,
        None,
    )
    .await?;
    sqlx::query("UPDATE billing_annotation SET reviewed_by=$1,reviewed_at=now(),review_note=$2,entry_id=$3 WHERE project_id=$4 AND id=$5")
        .bind(actor).bind(note).bind(entry).bind(project).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Approve a reviewed set of staged blocks for one timekeeper and service date.
/// A stale selection aborts the whole transaction.
pub async fn review_group(
    pg: &PostgresDb,
    project: Uuid,
    actor: Uuid,
    ids: &[Uuid],
    note: &str,
    billable: bool,
) -> Result<(), TimeEntryError> {
    let note = note.trim();
    if note.is_empty() || note.len() > 2000 || !(2..=50).contains(&ids.len()) {
        return Err(TimeEntryError::Invalid("group review"));
    }
    let pending = pending(pg, project).await?;
    let mut selected: Vec<_> = pending
        .into_iter()
        .filter(|row| ids.contains(&row.id))
        .collect();
    selected.sort_by_key(|row| row.id);
    let first = selected.first().ok_or(TimeEntryError::Conflict)?;
    if selected.len() != ids.len()
        || selected.iter().any(|row| {
            row.attorney_id != first.attorney_id || row.performed_on != first.performed_on
        })
    {
        return Err(TimeEntryError::Conflict);
    }
    let (decision, rate) = if billable {
        (
            Decision::Bill,
            billable_rate(pg, project, first.attorney_id, first.performed_on).await?,
        )
    } else {
        (Decision::NoCharge, 0)
    };
    let mut tx = pg.0.begin().await?;
    for row in selected {
        let claimed = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM billing_annotation WHERE project_id=$1 AND id=$2 AND reviewed_at IS NULL FOR UPDATE",
        ).bind(project).bind(row.id).fetch_optional(&mut *tx).await?;
        if claimed.is_none() {
            return Err(TimeEntryError::Conflict);
        }
        let entry = record_reviewed_time(
            &mut tx,
            project,
            actor,
            row.attorney_id,
            row.performed_on,
            row.tenths * 6,
            note,
            decision,
            rate,
            None,
            TimeEntrySource::Jujutsu,
            None,
        )
        .await?;
        sqlx::query("UPDATE billing_annotation SET reviewed_by=$1,reviewed_at=now(),review_note=$2,entry_id=$3 WHERE project_id=$4 AND id=$5")
            .bind(actor).bind(note).bind(entry).bind(project).bind(row.id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::{
        attorney_rates::{self, NewAttorneyRate},
        postgres::fixtures::{connect, fresh_schema},
    };

    #[tokio::test]
    async fn entered_time_bills_at_once_and_time_that_cannot_be_priced_stays_pending() {
        let Some((options, database)) = fresh_schema().await else {
            return;
        };
        let pg = connect(&options, &database).await;
        let fixture = crate::firm_side::tests::matter(&pg).await;
        let (project, lawyer) = (fixture.project_id, fixture.lawyer);
        let today = Utc::now().date_naive();
        let annotation = Annotation {
            id: Uuid::new_v4(),
            change_id: "k".repeat(32),
            commit_id: "a".repeat(40),
            tenths: 3,
            performed_on: today,
        };
        stage(&pg, project, lawyer, &annotation).await.unwrap();
        let id = annotation.id;

        // No wording, or wording that is only whitespace, leaves the time for review.
        for narrative in [None, Some("  ")] {
            assert!(!enter(&pg, project, lawyer, id, narrative).await.unwrap());
        }
        // No rate to price it at leaves it for review too.
        assert!(!enter(&pg, project, lawyer, id, Some("Drafted the motion"))
            .await
            .unwrap());
        assert!(is_pending(&pg, project, id).await.unwrap());
        assert!(time_entries::list_for_project(&pg, project)
            .await
            .unwrap()
            .is_empty());

        attorney_rates::set_hourly_rate(
            &pg,
            NewAttorneyRate {
                person_id: lawyer,
                project_id: None,
                hourly_rate_cents: 30_000,
                effective_on: today - Duration::days(365),
            },
        )
        .await
        .unwrap();
        assert!(
            enter(&pg, project, lawyer, id, Some(" Drafted the motion "))
                .await
                .unwrap()
        );
        assert!(!is_pending(&pg, project, id).await.unwrap());
        // A replay of time already entered changes nothing.
        assert!(!enter(&pg, project, lawyer, id, Some("Drafted the motion"))
            .await
            .unwrap());
        let entries = time_entries::list_for_project(&pg, project).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].attorney_id, lawyer);
        assert_eq!(entries[0].minutes, 18);
        assert_eq!(entries[0].description, "Drafted the motion");
        pg.pool().close().await;
    }
}
