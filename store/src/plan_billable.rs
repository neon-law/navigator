//! Plan-billable work: for every matter a Legal Plan referred, what its
//! logged time, recorded benefit terms, claims and costs say the plan and
//! its member owe. Read-only, and Firm-keyed on every row it touches.
//!
//! The arithmetic is [`assess`], which opens no connection: [`read`] hands
//! it one [`PlanMatter`] per Project. An amount the records cannot settle
//! is `None` (unknown), never zero, and stays out of the plan's totals.

use std::collections::BTreeMap;

use serde::Serialize;
use sqlx::Row;
use uuid::Uuid;

use crate::legal_plans::PlanCapShape;
use crate::plan_claims::ClaimError;
use crate::postgres::PostgresDb;

/// What one plan matter's records say, before any arithmetic.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanMatter {
    pub project: String,
    pub plan: String,
    pub plan_case_number: Option<String>,
    pub benefit_code: Option<String>,
    pub cap_shape: Option<String>,
    pub cap_cents: Option<i32>,
    pub cap_minutes: Option<i32>,
    pub plan_rate_cents_per_hour: Option<i32>,
    pub paralegal_rate_cents_per_hour: Option<i32>,
    pub member_rate_cents_per_hour: Option<i32>,
    /// Billable minutes, not written off, logged by a Person above the Clerk tier.
    pub attorney_minutes: i64,
    /// Billable minutes, not written off, logged by a Clerk.
    pub paralegal_minutes: i64,
    /// The amounts of the submitted claims; `None` when one records no amount.
    pub claimed_cents: Option<i64>,
    /// Confirmed cash received on those claims, net of reversals.
    pub paid_cents: i64,
    /// The Project is closed, or the plan matter carries its closing date.
    pub complete: bool,
    /// Confirmed, unbilled Project Costs; `None` when one is not in USD.
    pub expenses_cents: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BillableStatus {
    Accruing,
    ReadyToClaim,
    Claimed,
    Paid,
    MissingTerms,
    Unknown,
}

/// One plan matter's row in the report.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct MatterBillable {
    pub project: String,
    pub plan_case_number: Option<String>,
    pub attorney_minutes: i64,
    pub paralegal_minutes: i64,
    /// What the plan owes and no claim has asked for yet.
    pub plan_cents: Option<i64>,
    /// Time past an hourly cap, at the member rate.
    pub member_cents: Option<i64>,
    /// The member's to pay; never part of the plan amount.
    pub expenses_cents: Option<i64>,
    pub claimed_cents: Option<i64>,
    /// Confirmed cash the plan has paid, net of reversals.
    pub paid_cents: i64,
    pub status: BillableStatus,
    pub missing_terms: Vec<&'static str>,
}

/// One Legal Plan's confirmed totals and its matters.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct PlanBillable {
    pub ready_to_claim_cents: i64,
    pub accruing_cents: i64,
    pub member_cents: i64,
    pub expenses_cents: i64,
    /// Matters whose plan amount is unknown and so is in no total above.
    pub unconfirmed_matters: usize,
    pub matters: Vec<MatterBillable>,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct BillableReport {
    pub plans: BTreeMap<String, PlanBillable>,
}

enum Cap {
    Minutes(i64),
    Cents(i64),
    Flat(i64),
}

struct Owed {
    plan_cents: i64,
    member_cents: i64,
    status: BillableStatus,
}

/// `minutes` at an hourly rate, in whole cents; `None` past `i64`.
fn priced(minutes: i64, rate_cents_per_hour: Option<i32>) -> Option<i64> {
    minutes
        .checked_mul(i64::from(rate_cents_per_hour.unwrap_or(0)))
        .map(|cents| cents / 60)
}

/// The amounts one matter's records settle: `None` when a stored value is
/// unreadable, `Err` naming each blank term the arithmetic needs.
fn owed(matter: &PlanMatter) -> Option<Result<Owed, Vec<&'static str>>> {
    let shape = match matter.cap_shape.as_deref() {
        None => None,
        Some(shape) => Some(shape.parse::<PlanCapShape>().ok()?),
    };
    let mut missing = Vec::new();
    if matter.benefit_code.is_none() {
        missing.push("benefit");
    }
    let cap = match (shape, matter.cap_minutes, matter.cap_cents) {
        (Some(PlanCapShape::HourlyCap), Some(minutes), _) => Some(Cap::Minutes(i64::from(minutes))),
        (Some(PlanCapShape::DollarCap), _, Some(cents)) => Some(Cap::Cents(i64::from(cents))),
        (Some(PlanCapShape::FlatFee), _, Some(cents)) => Some(Cap::Flat(i64::from(cents))),
        (Some(PlanCapShape::ContestedUncontested), ..) => {
            missing.push("contested or uncontested scope");
            None
        }
        (Some(PlanCapShape::ConsultOnly), ..) => {
            missing.push("consultation fee");
            None
        }
        _ => {
            missing.push("cap");
            None
        }
    };
    // An hourly cap covers attorney time first, then paralegal time.
    let cap_minutes = match cap {
        Some(Cap::Minutes(minutes)) => minutes,
        _ => i64::MAX,
    };
    let total = matter
        .attorney_minutes
        .checked_add(matter.paralegal_minutes)?;
    let attorney = matter.attorney_minutes.min(cap_minutes);
    let paralegal = matter.paralegal_minutes.min(cap_minutes - attorney);
    let uncovered = total - attorney - paralegal;
    let timed = !matches!(cap, Some(Cap::Flat(_)));
    if timed && matter.plan_rate_cents_per_hour.is_none() {
        missing.push("plan rate");
    }
    if timed && paralegal > 0 && matter.paralegal_rate_cents_per_hour.is_none() {
        missing.push("paralegal rate");
    }
    if uncovered > 0 && matter.member_rate_cents_per_hour.is_none() {
        missing.push("member rate");
    }
    if matter.claimed_cents.is_none() {
        missing.push("claimed amount");
    }
    let (Some(cap), Some(claimed), true) = (cap, matter.claimed_cents, missing.is_empty()) else {
        return Some(Err(missing));
    };
    let time_cents = priced(attorney, matter.plan_rate_cents_per_hour)?
        + priced(paralegal, matter.paralegal_rate_cents_per_hour)?;
    let (covered, cap_used) = match cap {
        Cap::Minutes(minutes) => (time_cents, total >= minutes),
        Cap::Cents(cents) => (time_cents.min(cents), time_cents >= cents),
        Cap::Flat(cents) => (if total > 0 { cents } else { 0 }, total > 0),
    };
    let plan_cents = (covered - claimed).max(0);
    let status = if plan_cents > 0 {
        if cap_used || matter.complete {
            BillableStatus::ReadyToClaim
        } else {
            BillableStatus::Accruing
        }
    } else if claimed == 0 {
        BillableStatus::Accruing
    } else if matter.paid_cents >= claimed {
        BillableStatus::Paid
    } else {
        BillableStatus::Claimed
    };
    Some(Ok(Owed {
        plan_cents,
        member_cents: priced(uncovered, matter.member_rate_cents_per_hour)?,
        status,
    }))
}

/// One matter's row: what the plan owes at its own rates up to the cap,
/// less what claims already asked for, and what the member owes past it.
#[must_use]
pub fn assess(matter: PlanMatter) -> MatterBillable {
    let (status, amounts, missing_terms) = match owed(&matter) {
        None => (BillableStatus::Unknown, None, Vec::new()),
        Some(Err(missing)) => (BillableStatus::MissingTerms, None, missing),
        Some(Ok(owed)) => (
            owed.status,
            Some((owed.plan_cents, owed.member_cents)),
            Vec::new(),
        ),
    };
    MatterBillable {
        project: matter.project,
        plan_case_number: matter.plan_case_number,
        attorney_minutes: matter.attorney_minutes,
        paralegal_minutes: matter.paralegal_minutes,
        plan_cents: amounts.map(|(plan, _)| plan),
        member_cents: amounts.map(|(_, member)| member),
        expenses_cents: matter.expenses_cents,
        claimed_cents: matter.claimed_cents,
        paid_cents: matter.paid_cents,
        status,
        missing_terms,
    }
}

/// Every matter, grouped by Legal Plan, with each plan's confirmed totals.
#[must_use]
pub fn report(matters: Vec<PlanMatter>) -> BillableReport {
    let mut report = BillableReport::default();
    for matter in matters {
        let totals = report.plans.entry(matter.plan.clone()).or_default();
        let row = assess(matter);
        let plan_cents = row.plan_cents.unwrap_or(0);
        match row.status {
            BillableStatus::ReadyToClaim => totals.ready_to_claim_cents += plan_cents,
            BillableStatus::Accruing => totals.accruing_cents += plan_cents,
            _ => {}
        }
        totals.member_cents += row.member_cents.unwrap_or(0);
        totals.expenses_cents += row.expenses_cents.unwrap_or(0);
        totals.unconfirmed_matters += usize::from(row.plan_cents.is_none());
        totals.matters.push(row);
    }
    report
}

/// Read the Firm's plan matters among `projects` and assess each.
///
/// # Errors
/// [`ClaimError::Database`] when PostgreSQL cannot read the matters.
pub async fn read(
    pg: &PostgresDb,
    firm: Uuid,
    projects: &[Uuid],
) -> Result<BillableReport, ClaimError> {
    let rows = sqlx::query(
        "SELECT p.code, l.name, p.plan_case_number, p.benefit_code, p.plan_cap_shape,
                p.plan_cap_cents, p.plan_cap_minutes, p.plan_rate_cents_per_hour,
                p.plan_paralegal_rate_cents_per_hour, p.plan_member_rate_cents_per_hour,
                logged.attorney_minutes, logged.paralegal_minutes,
                claims.claimed_cents, claims.paid_cents,
                (p.status = 'closed' OR p.plan_closed_on IS NOT NULL) AS complete,
                costs.expenses_cents
         FROM project p JOIN legal_plan l ON l.id = p.legal_plan_id
         CROSS JOIN LATERAL (
             SELECT COALESCE(sum(t.minutes) FILTER (WHERE a.role <> 'clerk'), 0)::bigint AS attorney_minutes,
                    COALESCE(sum(t.minutes) FILTER (WHERE a.role = 'clerk'), 0)::bigint AS paralegal_minutes
             FROM time_entry t JOIN person a ON a.id = t.attorney_id
             WHERE t.project_id = p.id AND t.billable AND t.billing_status <> 'written_off'
         ) logged
         CROSS JOIN LATERAL (
             SELECT CASE WHEN bool_or(s.amount IS NULL) THEN NULL
                         ELSE COALESCE(sum(s.amount), 0) END::bigint AS claimed_cents,
                    COALESCE(sum(s.net), 0)::bigint AS paid_cents
             FROM (SELECT COALESCE((c.state->>'claimed_cents')::bigint,
                                   (c.state->>'approved_cents')::bigint) AS amount,
                          (c.state->>'net_cents')::bigint AS net
                   FROM legal_plan_claim c
                   WHERE c.project_id = p.id AND c.legal_plan_id = p.legal_plan_id
                     AND c.plan_case_number = p.plan_case_number
                     AND c.state->>'submitted_on' IS NOT NULL) s
         ) claims
         CROSS JOIN LATERAL (
             SELECT CASE WHEN bool_or(k.currency <> 'USD') THEN NULL
                         ELSE COALESCE(sum(k.amount_cents), 0) END::bigint AS expenses_cents
             FROM project_costs k
             WHERE k.project_id = p.id AND k.billing_status = 'unbilled'
               AND k.amount_status = 'confirmed'
         ) costs
         WHERE p.firm_id = $1 AND l.firm_id = $1 AND p.id = ANY($2)
         ORDER BY l.name, p.code",
    )
    .bind(firm)
    .bind(projects)
    .fetch_all(pg.pool())
    .await?;
    let mut matters = Vec::with_capacity(rows.len());
    for row in rows {
        matters.push(PlanMatter {
            project: row.try_get(0)?,
            plan: row.try_get(1)?,
            plan_case_number: row.try_get(2)?,
            benefit_code: row.try_get(3)?,
            cap_shape: row.try_get(4)?,
            cap_cents: row.try_get(5)?,
            cap_minutes: row.try_get(6)?,
            plan_rate_cents_per_hour: row.try_get(7)?,
            paralegal_rate_cents_per_hour: row.try_get(8)?,
            member_rate_cents_per_hour: row.try_get(9)?,
            attorney_minutes: row.try_get(10)?,
            paralegal_minutes: row.try_get(11)?,
            claimed_cents: row.try_get(12)?,
            paid_cents: row.try_get(13)?,
            complete: row.try_get(14)?,
            expenses_cents: row.try_get(15)?,
        });
    }
    Ok(report(matters))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matter(project: &str, shape: &str, minutes: i64) -> PlanMatter {
        PlanMatter {
            project: project.into(),
            plan: "Synthetic Plan".into(),
            benefit_code: Some("SAMPLE".into()),
            cap_shape: Some(shape.into()),
            plan_rate_cents_per_hour: Some(7_000),
            attorney_minutes: minutes,
            claimed_cents: Some(0),
            expenses_cents: Some(0),
            ..PlanMatter::default()
        }
    }

    fn hourly(project: &str, minutes: i64) -> PlanMatter {
        PlanMatter {
            cap_minutes: Some(600),
            ..matter(project, "hourly_cap", minutes)
        }
    }

    fn amounts(matter: PlanMatter) -> (Option<i64>, Option<i64>, BillableStatus) {
        let row = assess(matter);
        (row.plan_cents, row.member_cents, row.status)
    }

    #[test]
    fn four_plan_matters_split_into_plan_member_and_expense_amounts() {
        let a = PlanMatter {
            member_rate_cents_per_hour: Some(15_000),
            expenses_cents: Some(2_000),
            ..hourly("a", 720)
        };
        let b = PlanMatter {
            cap_cents: Some(30_000),
            ..matter("b", "dollar_cap", 300)
        };
        let c = hourly("c", 60);
        let d = PlanMatter {
            cap_shape: None,
            plan_rate_cents_per_hour: None,
            ..matter("d", "", 120)
        };
        let report = report(vec![a, b, c, d]);
        let plan = &report.plans["Synthetic Plan"];
        let rows: Vec<_> = plan
            .matters
            .iter()
            .map(|row| {
                (
                    row.plan_cents,
                    row.member_cents,
                    row.expenses_cents,
                    row.status,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    Some(70_000),
                    Some(30_000),
                    Some(2_000),
                    BillableStatus::ReadyToClaim
                ),
                (Some(30_000), Some(0), Some(0), BillableStatus::ReadyToClaim),
                (Some(7_000), Some(0), Some(0), BillableStatus::Accruing),
                (None, None, Some(0), BillableStatus::MissingTerms),
            ]
        );
        assert_eq!(plan.matters[3].missing_terms, ["cap", "plan rate"]);
        assert_eq!(
            (
                plan.ready_to_claim_cents,
                plan.accruing_cents,
                plan.member_cents,
                plan.expenses_cents,
                plan.unconfirmed_matters
            ),
            (100_000, 7_000, 30_000, 2_000, 1)
        );
        let json = serde_json::to_value(&report).unwrap();
        let unknown = &json["plans"]["Synthetic Plan"]["matters"][3];
        assert!(unknown["plan_cents"].is_null());
        assert!(unknown["member_cents"].is_null());
        assert_eq!(unknown["status"], "missing_terms");
    }

    #[test]
    fn each_blank_term_is_named_and_keeps_the_amount_unknown() {
        let blank = |matter: PlanMatter| assess(matter).missing_terms;
        assert_eq!(
            blank(PlanMatter {
                benefit_code: None,
                cap_minutes: None,
                ..hourly("blank", 60)
            }),
            ["benefit", "cap"]
        );
        assert_eq!(blank(matter("dollar", "dollar_cap", 60)), ["cap"]);
        assert_eq!(blank(matter("flat", "flat_fee", 60)), ["cap"]);
        assert_eq!(
            blank(PlanMatter {
                cap_cents: Some(50_000),
                ..matter("scope", "contested_uncontested", 60)
            }),
            ["contested or uncontested scope"]
        );
        assert_eq!(
            blank(matter("consult", "consult_only", 60)),
            ["consultation fee"]
        );
        // Paralegal time needs its own rate, time past the cap the member
        // rate, and a submitted claim its amount.
        assert_eq!(
            blank(PlanMatter {
                paralegal_minutes: 30,
                claimed_cents: None,
                ..hourly("rates", 660)
            }),
            ["member rate", "claimed amount"]
        );
        let rates = PlanMatter {
            paralegal_minutes: 30,
            ..hourly("rates", 60)
        };
        assert_eq!(blank(rates.clone()), ["paralegal rate"]);
        assert_eq!(assess(rates).status, BillableStatus::MissingTerms);
    }

    #[test]
    fn paralegal_time_takes_its_own_rate_after_attorney_time_fills_the_cap() {
        let mixed = PlanMatter {
            paralegal_minutes: 120,
            paralegal_rate_cents_per_hour: Some(3_000),
            member_rate_cents_per_hour: Some(15_000),
            ..hourly("mixed", 540)
        };
        // Nine attorney hours and one paralegal hour fill the cap; the
        // second paralegal hour is the member's.
        assert_eq!(
            amounts(mixed),
            (
                Some(63_000 + 3_000),
                Some(15_000),
                BillableStatus::ReadyToClaim
            )
        );
        let dollar = PlanMatter {
            cap_cents: Some(30_000),
            paralegal_minutes: 60,
            paralegal_rate_cents_per_hour: Some(3_000),
            ..matter("dollar", "dollar_cap", 60)
        };
        assert_eq!(
            amounts(dollar),
            (Some(10_000), Some(0), BillableStatus::Accruing)
        );
    }

    #[test]
    fn status_follows_the_cap_the_closing_and_the_claims() {
        let flat = |minutes| PlanMatter {
            cap_cents: Some(25_000),
            plan_rate_cents_per_hour: None,
            ..matter("flat", "flat_fee", minutes)
        };
        assert_eq!(
            amounts(flat(30)),
            (Some(25_000), Some(0), BillableStatus::ReadyToClaim)
        );
        assert_eq!(
            amounts(flat(0)),
            (Some(0), Some(0), BillableStatus::Accruing)
        );
        let closed = PlanMatter {
            complete: true,
            ..hourly("closed", 60)
        };
        assert_eq!(amounts(closed).2, BillableStatus::ReadyToClaim);
        let claimed = |claimed, paid| PlanMatter {
            claimed_cents: Some(claimed),
            paid_cents: paid,
            ..hourly("claimed", 60)
        };
        assert_eq!(
            amounts(claimed(3_000, 0)),
            (Some(4_000), Some(0), BillableStatus::Accruing)
        );
        assert_eq!(
            amounts(claimed(7_000, 0)),
            (Some(0), Some(0), BillableStatus::Claimed)
        );
        assert_eq!(
            amounts(claimed(9_000, 9_000)),
            (Some(0), Some(0), BillableStatus::Paid)
        );
    }

    #[test]
    fn an_unreadable_matter_is_unknown_and_never_zero() {
        let unreadable = [
            matter("shape", "retainer", 60),
            PlanMatter {
                cap_cents: Some(1),
                ..matter("minutes", "dollar_cap", i64::MAX)
            },
            PlanMatter {
                paralegal_minutes: 1,
                ..hourly("total", i64::MAX)
            },
            PlanMatter {
                cap_cents: Some(1),
                paralegal_minutes: i64::MAX / 7_000,
                paralegal_rate_cents_per_hour: Some(i32::MAX),
                ..matter("paralegal", "dollar_cap", 0)
            },
            PlanMatter {
                cap_minutes: Some(1),
                member_rate_cents_per_hour: Some(i32::MAX),
                ..matter("member", "hourly_cap", i64::MAX / 2)
            },
        ];
        let report = report(unreadable.into());
        let plan = &report.plans["Synthetic Plan"];
        assert_eq!(plan.unconfirmed_matters, 5);
        for row in &plan.matters {
            assert_eq!(
                (row.plan_cents, row.member_cents, row.status),
                (None, None, BillableStatus::Unknown)
            );
            assert!(row.missing_terms.is_empty());
        }
        assert_eq!((plan.ready_to_claim_cents, plan.member_cents), (0, 0));
    }

    mod database {
        use super::*;
        use crate::legal_plans::{self, NewLegalPlan};
        use crate::postgres::fixtures::{connect, fresh_schema};
        use crate::time_entries::{self, NewTimeEntry, TimeEntrySource};

        async fn id(pg: &PostgresDb, sql: &str, binds: &[Uuid]) -> Uuid {
            let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()));
            for bind in binds {
                query = query.bind(bind);
            }
            query.fetch_one(pg.pool()).await.unwrap()
        }

        async fn firm_with_plan(pg: &PostgresDb) -> (Uuid, Uuid) {
            let firm = id(
                pg,
                "INSERT INTO firm (id, name, slug, status) VALUES (gen_random_uuid(), \
                 'Synthetic Billable Firm', 'pb-' || gen_random_uuid(), 'active') RETURNING id",
                &[],
            )
            .await;
            let plan = legal_plans::create(
                pg,
                firm,
                &NewLegalPlan {
                    name: "Synthetic Plan".into(),
                    contact: None,
                    portal: None,
                    acceptance_sla_hours: Some(24),
                    turnaround_sla_days: Some(30),
                    reporting_requirements: None,
                },
            )
            .await
            .unwrap()
            .id;
            (firm, plan)
        }

        async fn person(pg: &PostgresDb, role: &str) -> Uuid {
            let sql = format!(
                "INSERT INTO person (id, name, email, role) VALUES (gen_random_uuid(), 'Synthetic \
                 Person', gen_random_uuid() || '@example.test', '{role}') RETURNING id"
            );
            id(pg, &sql, &[]).await
        }

        async fn project(pg: &PostgresDb, firm: Uuid, plan: Uuid, code: &str, terms: &str) -> Uuid {
            let sql = format!(
                "WITH kind AS (INSERT INTO entity_type (name) VALUES ('Synthetic Type {code}') \
                     RETURNING id), \
                 place AS (INSERT INTO jurisdiction (name) VALUES ('Synthetic Place {code}') \
                     RETURNING id), \
                 client AS (INSERT INTO entity (name, entity_type_id, jurisdiction_id) \
                     SELECT 'Synthetic Entity', kind.id, place.id FROM kind, place RETURNING id) \
                 INSERT INTO project (id, code, name, status, entity_id, firm_id, legal_plan_id, \
                     plan_case_number, benefit_code, plan_cap_shape, plan_cap_minutes, \
                     plan_cap_cents, plan_rate_cents_per_hour, \
                     plan_paralegal_rate_cents_per_hour, plan_member_rate_cents_per_hour) \
                 SELECT gen_random_uuid(), '{code}', 'Synthetic Matter', 'active', client.id, \
                     $1, $2, 'case-{code}', 'SAMPLE', {terms} FROM client RETURNING id"
            );
            id(pg, &sql, &[firm, plan]).await
        }

        async fn log(pg: &PostgresDb, project: Uuid, person: Uuid, minutes: i32, billable: bool) {
            sqlx::query(
                "INSERT INTO person_project_role (person_id, project_id, participation) \
                 SELECT id, $2, role FROM person WHERE id = $1 ON CONFLICT DO NOTHING",
            )
            .bind(person)
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
            time_entries::create(
                pg,
                project,
                person,
                &NewTimeEntry {
                    attorney_id: person,
                    performed_on: "2026-11-05".parse().unwrap(),
                    minutes,
                    description: "Synthetic plan work".into(),
                    billable,
                    rate_cents_per_hour: 40_000,
                    source: TimeEntrySource::Manual,
                    activity: None,
                },
            )
            .await
            .unwrap();
        }

        async fn cost(pg: &PostgresDb, project: Uuid, actor: Uuid, cents: i64, kind: [&str; 3]) {
            let mut tx = pg.pool().begin().await.unwrap();
            sqlx::query(
                "SELECT set_config('navigator.project_cost_actor', $1, true), \
                 set_config('navigator.project_cost_event_kind', 'created', true)",
            )
            .bind(actor.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "WITH receipt AS (INSERT INTO asset (storage_key, content_type, byte_size, \
                     sha256_hex, project_id, kind) VALUES (gen_random_uuid()::text, \
                     'application/pdf', 100, repeat('a', 64), $1, 'receipt') RETURNING id) \
                 INSERT INTO project_costs (id, project_id, occurred_on, payee, description, \
                     amount_cents, currency, amount_status, billing_status, receipt_document_id, \
                     source_reference, idempotency_payload, idempotency_key, inserted_at, \
                     updated_at) \
                 SELECT gen_random_uuid(), $1, current_date, 'Synthetic vendor', 'Synthetic cost', \
                     $2, $3, $4, $5, receipt.id, 'mercury::' || gen_random_uuid(), '{}'::jsonb, \
                     gen_random_uuid()::text, now(), now() FROM receipt",
            )
            .bind(project)
            .bind(cents)
            .bind(kind[0])
            .bind(kind[1])
            .bind(kind[2])
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        async fn claim(pg: &PostgresDb, project: Uuid, state: serde_json::Value) {
            sqlx::query(
                "INSERT INTO legal_plan_claim (id, project_id, legal_plan_id, plan_case_number, \
                 state) SELECT gen_random_uuid(), id, legal_plan_id, plan_case_number, $2 \
                 FROM project WHERE id = $1",
            )
            .bind(project)
            .bind(state)
            .execute(pg.pool())
            .await
            .unwrap();
        }

        #[tokio::test]
        #[allow(clippy::too_many_lines)] // One report read across two Firms, every column named.
        async fn the_firm_s_plan_matters_carry_their_time_claims_and_unbilled_costs() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let (firm, plan) = firm_with_plan(&pg).await;
            let (other_firm, other_plan) = firm_with_plan(&pg).await;
            let lawyer = person(&pg, "lawyer").await;
            let clerk = person(&pg, "clerk").await;
            let hourly = "'hourly_cap', 600, NULL, 7000, 3000, 15000";
            let capped = project(&pg, firm, plan, "pb-a", hourly).await;
            log(&pg, capped, lawyer, 600, true).await;
            log(&pg, capped, lawyer, 60, true).await;
            log(&pg, capped, clerk, 60, true).await;
            log(&pg, capped, lawyer, 45, false).await;
            let usd = |amount, billing| ["USD", amount, billing];
            cost(&pg, capped, lawyer, 2_000, usd("confirmed", "unbilled")).await;
            cost(&pg, capped, lawyer, 900, usd("estimated", "unbilled")).await;
            cost(&pg, capped, lawyer, 800, usd("confirmed", "resolved")).await;
            claim(&pg, capped, serde_json::json!({"stage": "completed"})).await;
            claim(
                &pg,
                capped,
                serde_json::json!({"submitted_on": "2026-11-06", "claimed_cents": 20_000,
                    "approved_cents": 1, "net_cents": 5_000}),
            )
            .await;
            claim(
                &pg,
                capped,
                serde_json::json!({"submitted_on": "2026-11-07", "claimed_cents": null,
                    "approved_cents": 10_000, "net_cents": 0}),
            )
            .await;
            let bare = project(
                &pg,
                firm,
                plan,
                "pb-b",
                "NULL, NULL, NULL, NULL, NULL, NULL",
            )
            .await;
            cost(&pg, bare, lawyer, 500, ["EUR", "confirmed", "unbilled"]).await;
            claim(
                &pg,
                bare,
                serde_json::json!({"submitted_on": "2026-11-06", "net_cents": 0}),
            )
            .await;
            sqlx::query("UPDATE project SET plan_closed_on = '2026-11-30' WHERE id = $1")
                .bind(bare)
                .execute(pg.pool())
                .await
                .unwrap();
            let hidden = project(&pg, firm, plan, "pb-c", hourly).await;
            let foreign = project(&pg, other_firm, other_plan, "pb-d", hourly).await;

            let visible = [capped, bare, foreign];
            let report = read(&pg, firm, &visible).await.unwrap();
            assert_eq!(report.plans.len(), 1);
            let plan = &report.plans["Synthetic Plan"];
            assert_eq!(
                plan.matters,
                [
                    MatterBillable {
                        project: "pb-a".into(),
                        plan_case_number: Some("case-pb-a".into()),
                        attorney_minutes: 660,
                        paralegal_minutes: 60,
                        plan_cents: Some(40_000),
                        member_cents: Some(30_000),
                        expenses_cents: Some(2_000),
                        claimed_cents: Some(30_000),
                        paid_cents: 5_000,
                        status: BillableStatus::ReadyToClaim,
                        missing_terms: Vec::new(),
                    },
                    MatterBillable {
                        project: "pb-b".into(),
                        plan_case_number: Some("case-pb-b".into()),
                        attorney_minutes: 0,
                        paralegal_minutes: 0,
                        plan_cents: None,
                        member_cents: None,
                        expenses_cents: None,
                        claimed_cents: None,
                        paid_cents: 0,
                        status: BillableStatus::MissingTerms,
                        missing_terms: vec!["cap", "plan rate", "claimed amount"],
                    },
                ]
            );
            assert_eq!(
                (plan.ready_to_claim_cents, plan.unconfirmed_matters),
                (40_000, 1)
            );
            let all = read(&pg, firm, &[capped, bare, hidden, foreign])
                .await
                .unwrap();
            assert_eq!(all.plans["Synthetic Plan"].matters.len(), 3);
            assert!(
                read(&pg, other_firm, &visible).await.unwrap().plans["Synthetic Plan"]
                    .matters
                    .iter()
                    .all(|row| row.project == "pb-d")
            );
        }
    }
}
