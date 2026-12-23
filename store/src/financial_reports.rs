//! The firm's financial reports over a set of matters (Waleed, 2026-12-05): realization (billed against worked),
//! collection (paid against billed), effective hourly rate, work-in-progress and receivables aging, hours and fees by
//! attorney, and net by matter. Profitability by practice area is the matter rows summed by the caller.
//!
//! Every figure is read from the ledgers themselves, so it agrees with the invoices and the matter's billing tab:
//!
//! - **Worked:** billable time performed in the window, each entry valued at its own frozen rate
//!   (`minutes × rate ÷ 60`, rounded down per entry, as [`crate::time_entries`] values it). Deleted entries are left
//!   out.
//! - **Billed and written off:** the same entries, by where they ended up. Realization is billed ÷ (billed + written
//!   off), so work still unbilled does not count against it.
//! - **Invoiced and collected:** invoices issued in the window that were sent (not drafts, pending Stripe drafts or
//!   void ones), and the payments received on them. Collection is collected ÷ invoiced.
//! - **Cash in:** every payment received in the window, whatever invoice it pays; the effective rate is cash in ÷
//!   billable hours worked in the window.
//! - **Costs:** costs advanced in the window; the unbilled ones (not yet invoiced to the client, or resolved without
//!   billing) come off the matter's net.
//! - **Aging, as of today:** unbilled billable work by days since it was performed, and the open balance of each sent
//!   invoice by days past its due date (its issue date when it has none).

use std::collections::HashMap;

use chrono::NaiveDate;
use sqlx::Row;
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// The dates the reports cover, inclusive, and the day aging is measured from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub today: NaiveDate,
}

/// One matter's figures in the window. Amounts are cents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatterFigures {
    pub billable_minutes: i64,
    pub other_minutes: i64,
    pub worked_cents: i64,
    pub billed_cents: i64,
    pub written_off_cents: i64,
    pub invoiced_cents: i64,
    /// Received on the invoices issued in the window.
    pub collected_cents: i64,
    /// Every payment received in the window.
    pub cash_cents: i64,
    pub costs_cents: i64,
    pub unbilled_costs_cents: i64,
}

/// One attorney's time in the window. Amounts are cents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttorneyFigures {
    pub billable_minutes: i64,
    pub other_minutes: i64,
    pub worked_cents: i64,
    pub billed_cents: i64,
    pub written_off_cents: i64,
    pub unbilled_cents: i64,
}

/// Amounts by age: 0–30 days, 31–60, 61–90 and over 90. For receivables the first bucket is "not yet due or up to 30
/// days past due".
pub type Aging = [i64; 4];

/// Every report's figures for a set of matters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Financials {
    pub matters: HashMap<Uuid, MatterFigures>,
    pub attorneys: HashMap<Uuid, AttorneyFigures>,
    pub wip: Aging,
    pub receivables: Aging,
}

fn bucket(days: i64) -> usize {
    match days {
        i64::MIN..=30 => 0,
        31..=60 => 1,
        61..=90 => 2,
        _ => 3,
    }
}

/// Read every figure for `projects` in `window`.
///
/// # Errors
/// A read fails.
pub async fn financials(
    pg: &PostgresDb,
    projects: &[Uuid],
    window: Window,
) -> Result<Financials, sqlx::Error> {
    let mut out = Financials::default();
    if projects.is_empty() {
        return Ok(out);
    }
    let pool = pg.pool();
    time(&mut out, pool, projects, window).await?;
    money(&mut out, pool, projects, window).await?;
    aging(&mut out, pool, projects, window.today).await?;
    Ok(out)
}

/// Time performed in the window, by matter and attorney.
async fn time(
    out: &mut Financials,
    pool: &sqlx::PgPool,
    projects: &[Uuid],
    window: Window,
) -> Result<(), sqlx::Error> {
    // Time performed in the window, by matter and attorney.
    for row in sqlx::query(
        "SELECT project_id, attorney_id, \
           COALESCE(SUM(minutes) FILTER (WHERE billable), 0)::bigint AS billable_minutes, \
           COALESCE(SUM(minutes) FILTER (WHERE NOT billable), 0)::bigint AS other_minutes, \
           COALESCE(SUM(minutes::bigint * rate_cents_per_hour / 60) FILTER (WHERE billable), 0)::bigint AS worked, \
           COALESCE(SUM(minutes::bigint * rate_cents_per_hour / 60) \
             FILTER (WHERE billable AND billing_status = 'invoiced'), 0)::bigint AS billed, \
           COALESCE(SUM(minutes::bigint * rate_cents_per_hour / 60) \
             FILTER (WHERE billable AND billing_status = 'written_off'), 0)::bigint AS written_off, \
           COALESCE(SUM(minutes::bigint * rate_cents_per_hour / 60) \
             FILTER (WHERE billable AND billing_status IN ('unbilled', 'reserved')), 0)::bigint AS unbilled \
         FROM time_entry \
         WHERE project_id = ANY($1) AND performed_on BETWEEN $2 AND $3 AND billing_status <> 'deleted' \
         GROUP BY project_id, attorney_id",
    )
    .bind(projects)
    .bind(window.start)
    .bind(window.end)
    .fetch_all(pool)
    .await?
    {
        let (billable, other, worked, billed, written_off, unbilled): (i64, i64, i64, i64, i64, i64) = (
            row.get("billable_minutes"),
            row.get("other_minutes"),
            row.get("worked"),
            row.get("billed"),
            row.get("written_off"),
            row.get("unbilled"),
        );
        let matter = out.matters.entry(row.get("project_id")).or_default();
        matter.billable_minutes += billable;
        matter.other_minutes += other;
        matter.worked_cents += worked;
        matter.billed_cents += billed;
        matter.written_off_cents += written_off;
        let attorney = out.attorneys.entry(row.get("attorney_id")).or_default();
        attorney.billable_minutes += billable;
        attorney.other_minutes += other;
        attorney.worked_cents += worked;
        attorney.billed_cents += billed;
        attorney.written_off_cents += written_off;
        attorney.unbilled_cents += unbilled;
    }
    Ok(())
}

/// Invoices issued in the window and what has been received on them, every payment received in it, and the costs
/// advanced in it.
async fn money(
    out: &mut Financials,
    pool: &sqlx::PgPool,
    projects: &[Uuid],
    window: Window,
) -> Result<(), sqlx::Error> {
    // Invoices issued in the window, and what has been received on them.
    for row in sqlx::query(
        "SELECT i.project_id, SUM(i.amount_cents)::bigint AS invoiced, \
           COALESCE(SUM((SELECT SUM(p.amount_cents) FROM matter_invoice_payment p WHERE p.invoice_id = i.id)), 0)::bigint \
             AS collected \
         FROM matter_invoice i \
         WHERE i.project_id = ANY($1) AND i.issued_on BETWEEN $2 AND $3 AND i.status IN ('sent', 'paid', 'uncollectible') \
         GROUP BY i.project_id",
    )
    .bind(projects)
    .bind(window.start)
    .bind(window.end)
    .fetch_all(pool)
    .await?
    {
        let matter = out.matters.entry(row.get("project_id")).or_default();
        matter.invoiced_cents += row.get::<i64, _>("invoiced");
        matter.collected_cents += row.get::<i64, _>("collected");
    }
    // Every payment received in the window.
    for row in sqlx::query(
        "SELECT i.project_id, SUM(p.amount_cents)::bigint AS cash \
         FROM matter_invoice_payment p JOIN matter_invoice i ON i.id = p.invoice_id \
         WHERE i.project_id = ANY($1) AND p.received_on BETWEEN $2 AND $3 AND i.status <> 'void' \
         GROUP BY i.project_id",
    )
    .bind(projects)
    .bind(window.start)
    .bind(window.end)
    .fetch_all(pool)
    .await?
    {
        out.matters
            .entry(row.get("project_id"))
            .or_default()
            .cash_cents += row.get::<i64, _>("cash");
    }
    // Costs advanced in the window.
    for row in sqlx::query(
        "SELECT project_id, SUM(amount_cents)::bigint AS costs, \
           COALESCE(SUM(amount_cents) FILTER (WHERE billing_status <> 'invoiced'), 0)::bigint AS unbilled \
         FROM project_costs \
         WHERE project_id = ANY($1) AND occurred_on BETWEEN $2 AND $3 AND billing_status <> 'deleted' \
         GROUP BY project_id",
    )
    .bind(projects)
    .bind(window.start)
    .bind(window.end)
    .fetch_all(pool)
    .await?
    {
        let matter = out.matters.entry(row.get("project_id")).or_default();
        matter.costs_cents += row.get::<i64, _>("costs");
        matter.unbilled_costs_cents += row.get::<i64, _>("unbilled");
    }
    Ok(())
}

/// Unbilled work and open receivables, by age as of `today`.
async fn aging(
    out: &mut Financials,
    pool: &sqlx::PgPool,
    projects: &[Uuid],
    today: NaiveDate,
) -> Result<(), sqlx::Error> {
    // Work in progress today: unbilled billable time by its age.
    for row in sqlx::query(
        "SELECT ($2::date - performed_on)::bigint AS age, \
           SUM(minutes::bigint * rate_cents_per_hour / 60)::bigint AS cents \
         FROM time_entry \
         WHERE project_id = ANY($1) AND billable AND billing_status IN ('unbilled', 'reserved') \
         GROUP BY 1",
    )
    .bind(projects)
    .bind(today)
    .fetch_all(pool)
    .await?
    {
        out.wip[bucket(row.get("age"))] += row.get::<i64, _>("cents");
    }
    // Receivables today: each sent invoice's open balance by days past due.
    for row in sqlx::query(
        "SELECT ($2::date - COALESCE(i.due_on, i.issued_on, $2::date))::bigint AS age, \
           i.amount_cents - COALESCE((SELECT SUM(p.amount_cents) FROM matter_invoice_payment p \
             WHERE p.invoice_id = i.id), 0)::bigint AS open \
         FROM matter_invoice i \
         WHERE i.project_id = ANY($1) AND i.status = 'sent'",
    )
    .bind(projects)
    .bind(today)
    .fetch_all(pool)
    .await?
    {
        let open: i64 = row.get("open");
        if open > 0 {
            out.receivables[bucket(row.get("age"))] += open;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets() {
        assert_eq!(
            [-5, 0, 30, 31, 60, 61, 90, 91].map(bucket),
            [0, 0, 0, 1, 1, 2, 2, 3]
        );
    }

    /// One matter with every kind of record: realization, collection, cash, costs and both agings come from the
    /// ledgers as the module documents.
    #[tokio::test]
    async fn the_figures_come_from_the_ledgers() {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let [lawyer, entity, invoice, old_invoice] = std::array::from_fn(|_| Uuid::now_v7());
            let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
            let seed = format!(
                "INSERT INTO person (id,name,email) VALUES ('{lawyer}','Lawyer','{lawyer}@example.com'); \
                 INSERT INTO entity_type (id,name) VALUES ('{entity}','Type {entity}'); \
                 INSERT INTO jurisdiction (id,name) VALUES ('{entity}','Jurisdiction {entity}'); \
                 INSERT INTO entity (id,name,entity_type_id,jurisdiction_id) VALUES ('{entity}','E','{entity}','{entity}'); \
                 INSERT INTO project (id,code,name,status,entity_id) VALUES ('{entity}','m-{entity}','M','active','{entity}'); \
                 INSERT INTO person_project_role (person_id,project_id,participation) VALUES ('{lawyer}','{entity}','lawyer'); \
                 INSERT INTO matter_invoice (id,project_id,source,external_id,reference,status,amount_cents,currency,issued_on,due_on) VALUES \
                   ('{invoice}','{entity}','check','c1','Nov','sent',30000,'USD','2026-11-20','2026-12-20'), \
                   ('{old_invoice}','{entity}','check','c0','Jul','sent',10000,'USD','2026-07-01','2026-07-31'); \
                 INSERT INTO matter_invoice_payment (id,invoice_id,amount_cents,received_on,source,external_id) VALUES \
                   ('{}','{invoice}',20000,'2026-11-25','check','p1'), ('{}','{old_invoice}',4000,'2026-11-02','check','p0');",
                Uuid::now_v7(),
                Uuid::now_v7(),
            );
            sqlx::raw_sql(sqlx::AssertSqlSafe(seed)).execute(pg.pool()).await.unwrap();
            let entry = |day: &str, minutes: i32, billable: bool, status: &str, invoice: Option<Uuid>| {
                let reason = if status == "written_off" { "'courtesy'" } else { "NULL" };
                let invoice = invoice.map_or("NULL".to_string(), |id| format!("'{id}'"));
                format!(
                    "INSERT INTO time_entry (id,project_id,attorney_id,performed_on,minutes,description,billable,\
                     rate_cents_per_hour,source,billing_status,matter_invoice_id,written_off_reason,inserted_at,updated_at) \
                     VALUES ('{}','{entity}','{lawyer}','{day}',{minutes},'Work',{billable},20000,'manual','{status}',\
                     {invoice},{reason},now(),now());",
                    Uuid::now_v7()
                )
            };
            let entries = [
                entry("2026-11-10", 90, true, "invoiced", Some(invoice)), // $300 billed
                entry("2026-11-11", 30, true, "written_off", None),       // $100 written off
                entry("2026-11-12", 60, false, "unbilled", None),         // non-billable hour
                entry("2026-11-30", 60, true, "unbilled", None),          // $200 WIP, 6 days old
                entry("2026-08-01", 30, true, "unbilled", None),          // $100 WIP, outside the window, over 90 days
            ]
            .concat();
            // Seed finished history directly: the audit triggers guard the live write paths, not this fixture.
            let entries = format!("BEGIN; SET LOCAL session_replication_role = replica; {entries} COMMIT;");
            sqlx::raw_sql(sqlx::AssertSqlSafe(entries))
                .execute(pg.pool())
                .await
                .unwrap();
            let cost = |day: &str, cents: i64, status: &str, invoice: &str| {
                let id = Uuid::now_v7();
                format!(
                    "INSERT INTO project_costs (id,project_id,occurred_on,payee,description,amount_cents,currency,\
                     amount_status,billing_status,receipt_document_id,matter_invoice_id,idempotency_key,\
                     idempotency_payload,inserted_at,updated_at) \
                     VALUES ('{id}','{entity}','{day}','Vendor','Fee',{cents},'USD','confirmed','{status}',\
                     '{id}',{invoice},'{id}','{{}}',now(),now());"
                )
            };
            let costs = [
                cost("2026-11-05", 2_500, "invoiced", &format!("'{invoice}'")),
                cost("2026-11-06", 700, "unbilled", "NULL"),
                cost("2026-10-31", 9_000, "unbilled", "NULL"), // outside the window
                cost("2026-11-07", 4_000, "deleted", "NULL"),
            ]
            .concat();
            let costs = format!("BEGIN; SET LOCAL session_replication_role = replica; {costs} COMMIT;");
            sqlx::raw_sql(sqlx::AssertSqlSafe(costs))
                .execute(pg.pool())
                .await
                .unwrap();
            let window = Window {
                start: NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
                end: NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
                today,
            };
            let figures = financials(&pg, &[entity], window).await.unwrap();
            let matter = &figures.matters[&entity];
            assert_eq!((matter.costs_cents, matter.unbilled_costs_cents), (3_200, 700));
            assert_eq!(matter.billable_minutes, 180);
            assert_eq!(matter.other_minutes, 60);
            assert_eq!(matter.worked_cents, 60_000);
            assert_eq!((matter.billed_cents, matter.written_off_cents), (30_000, 10_000));
            assert_eq!((matter.invoiced_cents, matter.collected_cents), (30_000, 20_000), "July's invoice is outside");
            assert_eq!(matter.cash_cents, 24_000, "both payments landed in November");
            assert_eq!(figures.attorneys[&lawyer].unbilled_cents, 20_000);
            assert_eq!(figures.wip, [20_000, 0, 0, 10_000]);
            assert_eq!(figures.receivables, [10_000, 0, 0, 6_000], "the July invoice is 128 days past due");
        })
        .await;
    }
}
