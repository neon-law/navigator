//! Firm-wide Practice and Legal Plan aggregates over recorded evidence.
use chrono::NaiveDate;
use serde::Serialize;
use sqlx::{postgres::PgRow, AssertSqlSafe, FromRow, Row as _};
use uuid::Uuid;

use crate::postgres::PostgresDb;

#[derive(Serialize)]
pub struct Activity {
    practice: String,
    source: String,
    opened: i64,
    closed: i64,
    inquiries: i64,
}

impl<'r> FromRow<'r, PgRow> for Activity {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            practice: row.try_get("practice")?,
            source: row.try_get("source")?,
            opened: row.try_get("opened")?,
            closed: row.try_get("closed")?,
            inquiries: row.try_get("inquiries")?,
        })
    }
}

#[derive(Serialize)]
pub struct Revenue {
    practice: String,
    source: String,
    currency: String,
    recorded_as: String,
    billed_cents: i64,
    collected_cents: i64,
    unpriced_filings: i64,
}

impl<'r> FromRow<'r, PgRow> for Revenue {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            practice: row.try_get("practice")?,
            source: row.try_get("source")?,
            currency: row.try_get("currency")?,
            recorded_as: row.try_get("recorded_as")?,
            billed_cents: row.try_get("billed_cents")?,
            collected_cents: row.try_get("collected_cents")?,
            unpriced_filings: row.try_get("unpriced_filings")?,
        })
    }
}

#[derive(Serialize)]
pub struct PlanWork {
    matter_type: String,
    minutes: i64,
    time_cost_cents: i64,
    plan_collections_cents: i64,
    cents_per_hour: Option<i64>,
    contribution_cents_per_hour: Option<i64>,
}

impl<'r> FromRow<'r, PgRow> for PlanWork {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            matter_type: row.try_get("matter_type")?,
            minutes: row.try_get("minutes")?,
            time_cost_cents: row.try_get("time_cost_cents")?,
            plan_collections_cents: row.try_get("plan_collections_cents")?,
            cents_per_hour: None,
            contribution_cents_per_hour: None,
        })
    }
}

#[derive(Serialize)]
pub struct Report {
    from: NaiveDate,
    through: NaiveDate,
    activity: Vec<Activity>,
    revenue: Vec<Revenue>,
    plan_work: Vec<PlanWork>,
    evidence: [&'static str; 4],
}

/// The Firm's current Project classification, used consistently across the
/// independent activity and revenue reads. An explicit source label is only
/// evidence when a Project has exactly one.
const PROJECTS: &str = r"
WITH matters AS (
    SELECT p.id,p.legal_plan_id,p.plan_matter_type,
      coalesce(nullif(split_part(p.kit_version,'/',2),''),p.plan_matter_type,'Unrecorded') AS practice,
      coalesce(lp.name,source.name,'Unrecorded') AS source,
      coalesce((SELECT min(t.effective_at AT TIME ZONE 'UTC')::date FROM project_status_transition t
                WHERE t.project_id=p.id AND t.to_status='open'), p.plan_accepted_on,
               CASE WHEN p.status IN ('open','closed','archived')
                    THEN (p.inserted_at AT TIME ZONE 'UTC')::date END) AS opened,
      coalesce((SELECT max(t.effective_at AT TIME ZONE 'UTC')::date FROM project_status_transition t
                WHERE t.project_id=p.id AND t.to_status='closed'), p.plan_closed_on) AS closed
    FROM project p
    LEFT JOIN legal_plan lp ON lp.id=p.legal_plan_id AND lp.firm_id=p.firm_id
    LEFT JOIN LATERAL (
      SELECT CASE WHEN count(*)=1 THEN min(l.name) END AS name
      FROM project_label_assignment a JOIN project_label l ON l.id=a.label_id AND l.firm_id=p.firm_id
      WHERE a.project_id=p.id AND lower(l.category)='source' AND l.retired_at IS NULL
    ) source ON true
    WHERE p.firm_id=$1
)
";

const ACTIVITY: &str = r"
, activity AS (
    SELECT practice,source,
      (opened BETWEEN $2 AND $3)::int AS opened,
      (closed BETWEEN $2 AND $3)::int AS closed,0 AS inquiries FROM matters
    WHERE opened BETWEEN $2 AND $3 OR closed BETWEEN $2 AND $3
    UNION ALL
    SELECT coalesce(m.practice,p.plan_matter_type,'Unrecorded'),coalesce(lp.name,p.provider),
      0,0,1 FROM plan_intake p
    LEFT JOIN legal_plan lp ON lp.id=p.legal_plan_id AND lp.firm_id=p.firm_id
    LEFT JOIN matters m ON m.id=p.project_id
    WHERE p.firm_id=$1 AND (p.assigned_at AT TIME ZONE 'UTC')::date BETWEEN $2 AND $3
    UNION ALL
    SELECT 'Unrecorded','Website',0,0,1
    FROM lead_intake i WHERE i.firm_id=$1
      AND (i.submitted_at AT TIME ZONE 'UTC')::date BETWEEN $2 AND $3
)
SELECT practice,source,coalesce(sum(opened),0) AS opened,coalesce(sum(closed),0) AS closed,
  sum(inquiries) AS inquiries FROM activity GROUP BY practice,source ORDER BY practice,source
";

const REVENUE: &str = r"
, cash AS (
    SELECT m.practice,m.source,i.currency,'Matter Invoice' AS recorded_as,i.amount_cents AS billed,
      0::bigint AS collected,0 AS unpriced
    FROM matters m JOIN matter_invoice i ON i.project_id=m.id
    WHERE i.issued_on BETWEEN $2 AND $3 AND i.status IN ('sent','paid','uncollectible')
    UNION ALL
    SELECT m.practice,m.source,i.currency,'Matter Invoice',0,p.amount_cents,0
    FROM matters m JOIN matter_invoice i ON i.project_id=m.id
    JOIN matter_invoice_payment p ON p.invoice_id=i.id WHERE p.received_on BETWEEN $2 AND $3
    UNION ALL
    SELECT m.practice,m.source,'USD','Legal Plan Claim',
      CASE WHEN e.event->>'type' IN ('submission','group_submission')
        THEN coalesce((e.event->>'claimed_cents')::bigint,0) ELSE 0 END,
      CASE e.event->>'type' WHEN 'payment' THEN (e.event->>'cents')::bigint
        WHEN 'reversal' THEN -(e.event->>'cents')::bigint ELSE 0 END,
      (e.event->>'type'='submission' AND e.event->>'claimed_cents' IS NULL)::int
    FROM matters m JOIN legal_plan_claim c ON c.project_id=m.id AND c.legal_plan_id=m.legal_plan_id
    JOIN legal_plan_claim_event e ON e.claim_id=c.id AND e.legal_plan_id=c.legal_plan_id
    WHERE e.occurred_on BETWEEN $2 AND $3
      AND (e.event->>'type' IN ('group_submission','payment','reversal')
           OR (e.event->>'type'='submission' AND NOT (c.state ? 'grouped_allocations')))
)
SELECT practice,source,currency,recorded_as,
  sum(billed)::bigint AS billed_cents,sum(collected)::bigint AS collected_cents,
  sum(unpriced) AS unpriced_filings
FROM cash GROUP BY practice,source,currency,recorded_as ORDER BY practice,source,currency,recorded_as
";

const PLAN_WORK: &str = r"
, types AS (
    SELECT id,legal_plan_id,coalesce(plan_matter_type,'Unrecorded') AS matter_type
    FROM matters WHERE legal_plan_id IS NOT NULL
), entries AS (
    SELECT p.matter_type,t.minutes::bigint AS minutes,
      (t.minutes::bigint * t.rate_cents_per_hour / 60) AS cost,0::bigint AS collected
    FROM types p JOIN time_entry t ON t.project_id=p.id WHERE t.performed_on BETWEEN $2 AND $3
    UNION ALL
    SELECT p.matter_type,0,0,
      CASE WHEN e.event->>'type'='reversal' THEN -(e.event->>'cents')::bigint
           ELSE (e.event->>'cents')::bigint END
    FROM types p JOIN legal_plan_claim c ON c.project_id=p.id AND c.legal_plan_id=p.legal_plan_id
    JOIN legal_plan_claim_event e ON e.claim_id=c.id AND e.legal_plan_id=c.legal_plan_id
    WHERE e.occurred_on BETWEEN $2 AND $3 AND e.event->>'type' IN ('payment','reversal')
)
SELECT matter_type,sum(minutes)::bigint AS minutes,sum(cost)::bigint AS time_cost_cents,
  sum(collected)::bigint AS plan_collections_cents FROM entries GROUP BY matter_type ORDER BY matter_type
";

pub async fn read(
    db: &PostgresDb,
    firm: Uuid,
    from: NaiveDate,
    through: NaiveDate,
) -> Result<Report, sqlx::Error> {
    let mut tx = db.pool().begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let activity = sqlx::query_as(AssertSqlSafe(format!("{PROJECTS}{ACTIVITY}")))
        .bind(firm)
        .bind(from)
        .bind(through)
        .fetch_all(&mut *tx)
        .await?;
    let revenue = sqlx::query_as(AssertSqlSafe(format!("{PROJECTS}{REVENUE}")))
        .bind(firm)
        .bind(from)
        .bind(through)
        .fetch_all(&mut *tx)
        .await?;
    let mut plan_work =
        sqlx::query_as::<_, PlanWork>(AssertSqlSafe(format!("{PROJECTS}{PLAN_WORK}")))
            .bind(firm)
            .bind(from)
            .bind(through)
            .fetch_all(&mut *tx)
            .await?;
    tx.commit().await?;
    for row in &mut plan_work {
        if row.minutes > 0 {
            row.cents_per_hour = Some(crate::plan_metrics::margin_cents_per_hour(
                row.plan_collections_cents,
                row.minutes,
            ));
            row.contribution_cents_per_hour = Some(crate::plan_metrics::margin_cents_per_hour(
                row.plan_collections_cents - row.time_cost_cents,
                row.minutes,
            ));
        }
    }
    Ok(Report {
        from,
        through,
        activity,
        revenue,
        plan_work,
        evidence: [
            "Recording coverage varies. Unrecorded classifications stay visible and website inquiries have no recorded practice.",
            "Inquiry counts include all recorded website intakes and plan referrals, including those declined.",
            "Invoice and initial claim filing totals are shown separately; payments use their recorded receipt dates.",
            "Plan yield uses collections and recorded time in the same period. The rate comparison values time at the recorded Attorney Rate. Use actual labor costs to assess profitability.",
        ],
    })
}
