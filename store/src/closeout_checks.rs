//! [Closeout Checks](../../docs/glossary/closeout-check.md): whether a matter's
//! billing is settled and whether a testimonial is on file.
//!
//! Both are derived from the records that already hold them, never stored, so
//! a check turns green the moment the last invoice is paid or the client's
//! testimonial is saved. Routine closeout requires settled ARAG and `LegalEASE`
//! claims. The other checks are advisory.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::matter_financials::MatterFinancials;
use crate::matter_invoices::{MatterInvoice, Status};
use crate::plan_assignment::{provider_for_plan_name, PlanProvider};
use crate::postgres::PostgresDb;

/// One Legal Plan Claim's settlement facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimFacts {
    /// The claim's stage: `completed`, `prepared`, `submitted`, `approved` or `denied`.
    pub stage: String,
    pub approved_cents: Option<i64>,
    pub net_cents: i64,
}

/// A matter's two Closeout Checks and, while billing is unsettled, what holds it open.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseoutChecks {
    pub billing_complete: bool,
    pub testimonial_complete: bool,
    /// What still keeps billing open, in plain words; empty once billing is complete.
    #[serde(default)]
    pub billing_open: Vec<String>,
    /// Claims that prevent routine closeout, with their outstanding amounts if known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub legal_plan_payment_blockers: Vec<String>,
}

impl CloseoutChecks {
    /// Billing is complete when nothing is left to bill or collect and something was billed:
    /// no unbilled time or costs, no draft or unpaid invoice, every Legal Plan Claim
    /// decided and any approved amount received.
    #[must_use]
    pub fn evaluate(
        financials: MatterFinancials,
        invoices: &[MatterInvoice],
        claims: &[ClaimFacts],
        testimonial: bool,
    ) -> Self {
        let mut open = Vec::new();
        if financials.wip_cents > 0 {
            open.push(format!(
                "{} of unbilled work",
                dollars(financials.wip_cents)
            ));
        }
        if financials.outstanding_cents > 0 {
            open.push(format!(
                "{} unpaid on invoices",
                dollars(financials.outstanding_cents)
            ));
        }
        let unsent = invoices
            .iter()
            .filter(|i| matches!(i.status, Status::Pending | Status::Draft))
            .count();
        if unsent > 0 {
            open.push(format!("{unsent} invoice(s) not yet sent"));
        }
        if invoices.iter().any(|i| i.status == Status::Disputed) {
            open.push("a disputed invoice".into());
        }
        let undecided = claims
            .iter()
            .filter(|c| !matches!(c.stage.as_str(), "approved" | "denied"))
            .count();
        if undecided > 0 {
            open.push(format!("{undecided} Legal Plan Claim(s) not yet decided"));
        }
        let unpaid: i64 = claims
            .iter()
            .filter(|c| c.stage == "approved")
            .filter_map(|c| c.approved_cents.map(|a| (a - c.net_cents).max(0)))
            .sum();
        if unpaid > 0 {
            open.push(format!(
                "{} approved on claims but not received",
                dollars(unpaid)
            ));
        }
        let billed = invoices.iter().any(|i| {
            matches!(
                i.status,
                Status::Sent | Status::Paid | Status::Uncollectible | Status::Disputed
            )
        }) || !claims.is_empty();
        if !billed {
            open.push("no invoice or Legal Plan Claim recorded".into());
        }
        Self {
            billing_complete: open.is_empty(),
            testimonial_complete: testimonial,
            billing_open: open,
            legal_plan_payment_blockers: Vec::new(),
        }
    }
}

struct ClaimSettlement {
    id: Uuid,
    project_id: Uuid,
    plan_name: String,
    facts: ClaimFacts,
}

impl ClaimSettlement {
    fn payment_blocker(&self) -> Option<String> {
        if !matches!(
            provider_for_plan_name(&self.plan_name),
            Some(PlanProvider::Arag | PlanProvider::LegalEase)
        ) {
            return None;
        }
        let id = self.id;
        match (self.facts.stage.as_str(), self.facts.approved_cents) {
            ("denied", _) => None,
            ("approved", Some(approved)) => {
                let outstanding = approved.saturating_sub(self.facts.net_cents);
                (outstanding > 0).then(|| {
                    format!(
                        "Legal Plan Claim {id} has {} outstanding",
                        dollars(outstanding)
                    )
                })
            }
            _ => Some(format!("Legal Plan Claim {id} is awaiting a decision")),
        }
    }
}

async fn claim_settlements(
    connection: &mut sqlx::PgConnection,
    projects: &[Uuid],
) -> Result<Vec<ClaimSettlement>, sqlx::Error> {
    type ClaimRow = (Uuid, Uuid, String, String, Option<i64>, i64);
    let rows: Vec<ClaimRow> = sqlx::query_as(
        "SELECT c.id, c.project_id, p.name AS plan_name, c.state->>'stage' AS stage,
                (c.state->>'approved_cents')::BIGINT AS approved_cents,
                COALESCE((c.state->>'net_cents')::BIGINT, 0) AS net_cents
         FROM legal_plan_claim c JOIN legal_plan p ON p.id=c.legal_plan_id
         WHERE c.project_id = ANY($1) AND c.state->>'stage' <> 'grouped' ORDER BY c.id",
    )
    .bind(projects)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, project_id, plan_name, stage, approved_cents, net_cents)| ClaimSettlement {
                id,
                project_id,
                plan_name,
                facts: ClaimFacts {
                    stage,
                    approved_cents,
                    net_cents,
                },
            },
        )
        .collect())
}

/// Read the same payment blockers as the status projection while the close
/// transaction holds the Project lock used by claim event recording.
pub(crate) async fn legal_plan_payment_blockers(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    Ok(claim_settlements(connection, &[project])
        .await?
        .iter()
        .filter_map(ClaimSettlement::payment_blocker)
        .collect())
}

fn dollars(cents: i64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// Errors reading the Closeout Checks.
#[derive(Debug, thiserror::Error)]
pub enum CloseoutChecksError {
    #[error("billing lookup failed: {0}")]
    Financials(#[from] crate::matter_financials::MatterFinancialsError),
    #[error("invoice lookup failed: {0}")]
    Invoices(#[from] crate::matter_invoices::MatterInvoiceError),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

/// The Closeout Checks for each of `project_ids`.
///
/// # Errors
/// [`CloseoutChecksError`] when a billing, claim or testimonial read fails.
pub async fn for_projects(
    application_store: &ApplicationStore,
    pg: &PostgresDb,
    project_ids: &[Uuid],
) -> Result<HashMap<Uuid, CloseoutChecks>, CloseoutChecksError> {
    if project_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut invoices: HashMap<Uuid, Vec<MatterInvoice>> = HashMap::new();
    for invoice in crate::matter_invoices::for_projects(application_store, project_ids).await? {
        invoices
            .entry(invoice.project_id)
            .or_default()
            .push(invoice);
    }
    let mut claims: HashMap<Uuid, Vec<ClaimFacts>> = HashMap::new();
    let mut payment_blockers: HashMap<Uuid, Vec<String>> = HashMap::new();
    let settlements = {
        let mut connection = pg.0.acquire().await?;
        claim_settlements(&mut connection, project_ids).await?
    };
    for claim in settlements {
        if let Some(blocker) = claim.payment_blocker() {
            payment_blockers
                .entry(claim.project_id)
                .or_default()
                .push(blocker);
        }
        claims
            .entry(claim.project_id)
            .or_default()
            .push(claim.facts);
    }
    let testimonials: HashSet<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT project_id FROM testimonial WHERE project_id = ANY($1)",
    )
    .bind(project_ids)
    .fetch_all(&pg.0)
    .await?
    .into_iter()
    .collect();
    let mut checks = HashMap::with_capacity(project_ids.len());
    for id in project_ids {
        let financials = crate::matter_financials::for_project(application_store, pg, *id).await?;
        let mut check = CloseoutChecks::evaluate(
            financials,
            invoices.get(id).map_or(&[][..], Vec::as_slice),
            claims.get(id).map_or(&[][..], Vec::as_slice),
            testimonials.contains(id),
        );
        check.legal_plan_payment_blockers = payment_blockers.remove(id).unwrap_or_default();
        checks.insert(*id, check);
    }
    Ok(checks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matter_invoices::Source;

    fn invoice(status: Status, amount_cents: i64, amount_paid_cents: i64) -> MatterInvoice {
        MatterInvoice {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            source: Source::Stripe,
            external_id: None,
            reference: "Matter 0000".into(),
            status,
            amount_cents,
            amount_paid_cents,
            carried_payment_cents: 0,
            clearing_cents: 0,
            replacement_state: None,
            currency: "USD".into(),
            issued_on: None,
            due_on: None,
            payer: None,
            memo: None,
            status_reason: None,
            client_visible: true,
            invoice_document_id: None,
            invoice_number: None,
            stripe_account_id: None,
            destination: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn claim(stage: &str, approved: Option<i64>, net: i64) -> ClaimFacts {
        ClaimFacts {
            stage: stage.into(),
            approved_cents: approved,
            net_cents: net,
        }
    }

    #[test]
    fn a_paid_invoice_and_a_testimonial_complete_both_checks() {
        let checks = CloseoutChecks::evaluate(
            MatterFinancials::default(),
            &[invoice(Status::Paid, 50_000, 50_000)],
            &[],
            true,
        );
        assert!(checks.billing_complete && checks.testimonial_complete);
        assert!(checks.billing_open.is_empty());
    }

    #[test]
    fn a_matter_with_nothing_billed_is_not_complete() {
        let checks = CloseoutChecks::evaluate(MatterFinancials::default(), &[], &[], false);
        assert!(!checks.billing_complete && !checks.testimonial_complete);
        assert_eq!(
            checks.billing_open,
            ["no invoice or Legal Plan Claim recorded"]
        );
    }

    #[test]
    fn unbilled_work_unsent_invoices_and_undecided_claims_hold_billing_open() {
        let financials = MatterFinancials {
            wip_cents: 30_000,
            outstanding_cents: 12_550,
            ..MatterFinancials::default()
        };
        let checks = CloseoutChecks::evaluate(
            financials,
            &[invoice(Status::Draft, 1_000, 0)],
            &[claim("submitted", None, 0)],
            false,
        );
        assert_eq!(
            checks.billing_open,
            [
                "$300.00 of unbilled work",
                "$125.50 unpaid on invoices",
                "1 invoice(s) not yet sent",
                "1 Legal Plan Claim(s) not yet decided",
            ]
        );
    }

    #[test]
    fn an_approved_claim_counts_only_once_its_payment_is_received() {
        let unpaid = CloseoutChecks::evaluate(
            MatterFinancials::default(),
            &[],
            &[claim("approved", Some(24_000), 0)],
            false,
        );
        assert_eq!(
            unpaid.billing_open,
            ["$240.00 approved on claims but not received"]
        );
        let paid = CloseoutChecks::evaluate(
            MatterFinancials::default(),
            &[],
            &[
                claim("approved", Some(24_000), 24_000),
                claim("denied", None, 0),
            ],
            false,
        );
        assert!(paid.billing_complete);
    }

    #[test]
    fn only_carrier_claims_awaiting_a_decision_or_cash_block_payment_closeout() {
        let settlement = |plan: &str, facts| ClaimSettlement {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            plan_name: plan.into(),
            facts,
        };
        assert_eq!(
            settlement("ARAG", claim("approved", Some(12_345), 2_000)).payment_blocker(),
            Some(format!(
                "Legal Plan Claim {} has $103.45 outstanding",
                Uuid::nil()
            ))
        );
        assert_eq!(
            settlement("LegalEASE", claim("approved", Some(5_000), 5_000)).payment_blocker(),
            None
        );
        assert_eq!(
            settlement("ARAG", claim("denied", None, 0)).payment_blocker(),
            None
        );
        for stage in ["completed", "prepared", "submitted"] {
            assert_eq!(
                settlement("ARAG", claim(stage, None, 0)).payment_blocker(),
                Some(format!(
                    "Legal Plan Claim {} is awaiting a decision",
                    Uuid::nil()
                ))
            );
        }
        assert_eq!(
            settlement("Example Plan", claim("submitted", None, 0)).payment_blocker(),
            None,
            "a plan outside the named carriers is settled by its own terms"
        );
        assert_eq!(dollars(7), "$0.07");
    }

    #[tokio::test]
    async fn a_disputed_invoice_holds_only_its_own_matter_open() {
        crate::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = PostgresDb::application().await.unwrap();
            let disputed = crate::test_support::seed_project_on_firm(&db, None, "Disputed").await.id;
            let other = crate::test_support::seed_project_on_firm(&db, None, "Other").await.id;
            sqlx::query(
                "INSERT INTO matter_invoice (id,project_id,source,external_id,reference,status,amount_cents,currency)
                 VALUES ($1,$2,'check','sample-1','Sample','disputed',5000,'USD')",
            )
            .bind(Uuid::now_v7())
            .bind(disputed)
            .execute(pg.pool())
            .await
            .unwrap();
            let checks = for_projects(&db, &pg, &[disputed, other]).await.unwrap();
            let holds = |id: Uuid| checks[&id].billing_open.contains(&"a disputed invoice".into());
            assert!(holds(disputed) && !checks[&disputed].billing_complete);
            assert!(!holds(other));

            assert!(for_projects(&db, &pg, &[]).await.unwrap().is_empty());
            let (firm, _) = crate::test_support::seed_firm_with_new_brand(&db, "sample-closeout").await;
            let (plan, claim) = (Uuid::now_v7(), Uuid::now_v7());
            sqlx::query(
                "INSERT INTO legal_plan (id,firm_id,name) VALUES ($1,$2,'ARAG')",
            )
            .bind(plan)
            .bind(firm)
            .execute(pg.pool())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO legal_plan_claim (id,project_id,legal_plan_id,plan_case_number,state)
                 VALUES ($1,$2,$3,'SAMPLE-1','{\"stage\": \"submitted\"}')",
            )
            .bind(claim)
            .bind(other)
            .bind(plan)
            .execute(pg.pool())
            .await
            .unwrap();
            let checks = for_projects(&db, &pg, &[disputed, other]).await.unwrap();
            assert_eq!(
                checks[&other].legal_plan_payment_blockers,
                [format!("Legal Plan Claim {claim} is awaiting a decision")]
            );
            assert!(checks[&disputed].legal_plan_payment_blockers.is_empty());
        })
        .await;
    }
}
