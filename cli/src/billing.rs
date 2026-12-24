//! The signed-in lawyer's private billing worklist.
use std::{fmt::Write, process::ExitCode, time::Duration};

use anyhow::{anyhow, Context, Result};
use model::billing_report::{BillingAction, BillingReport, ClaimBilling, ContingencyBilling};

use crate::{legal_plans, remote};

pub use crate::legal_plans::ClaimCmd as ProjectBillingCmd;

pub async fn personal(host: Option<&str>, json: bool) -> ExitCode {
    let result = async {
        let (base, token) = remote::resolve(host)?;
        read(&format!("{base}/app/api/billing"), &token, json).await
    }
    .await;
    finish("billing", result)
}

pub async fn project(
    host: Option<&str>,
    project: Option<&str>,
    json: bool,
    action: Option<ProjectBillingCmd>,
) -> ExitCode {
    let result = async {
        let (route, token, id) = legal_plans::project_route(host, project).await?;
        match action {
            None | Some(ProjectBillingCmd::Status) => {
                read(&format!("{route}/billing"), &token, json).await
            }
            Some(action) => {
                let result = legal_plans::claim_command(&route, &token, id, action).await?;
                Ok(serde_json::to_string_pretty(&result)?)
            }
        }
    }
    .await;
    finish("project billing", result)
}

async fn read(route: &str, token: &str, json: bool) -> Result<String> {
    let response = remote::authenticated_client_builder(route)?
        .build()?
        .get(route)
        .bearer_auth(token)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("request billing report")?;
    let status = response.status();
    if !status.is_success() {
        return Err(anyhow!("billing report refused ({status})"));
    }
    let report = response
        .json::<BillingReport>()
        .await
        .context("read billing report")?;
    if json {
        Ok(serde_json::to_string_pretty(&report)?)
    } else {
        Ok(render(&report))
    }
}

pub(crate) fn finish(command: &str, result: Result<String>) -> ExitCode {
    match result {
        Ok(text) => {
            println!("{}", text.trim_end());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator {command}: {error:#}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn money(cents: Option<i64>) -> String {
    cents.map_or_else(
        || "unknown".into(),
        |cents| {
            let sign = if cents < 0 { "-" } else { "" };
            let amount = cents.unsigned_abs();
            format!("{sign}${}.{:02}", amount / 100, amount % 100)
        },
    )
}

fn render(report: &BillingReport) -> String {
    let mut text = String::new();
    write_actions(&mut text, &report.needs_my_action);
    write_claim_group(&mut text, "Accruing", &report.accruing_claims);
    let (heading, time) = report
        .project_time
        .as_ref()
        .map_or(("My time", &report.my_time), |time| ("Project time", time));
    let _ = writeln!(text, "\n{heading}");
    if time.is_empty() {
        let _ = writeln!(text, "  No Time Entries or pending Billing Annotations");
    }
    for time in time {
        let _ = write!(
            text,
            "  {} · {} · {} min · {} · {} · {}",
            time.project, time.performed_on, time.minutes, time.status, time.id, time.description
        );
        if time.backfilled {
            let _ = write!(text, " · backfilled");
        }
        if let Some(timekeeper) = time.timekeeper {
            let _ = write!(text, " · timekeeper {timekeeper}");
        }
        let _ = writeln!(text);
    }
    let _ = writeln!(text, "\nVerified projected fees for completed work");
    let projected = report
        .verified_projected_fees
        .iter()
        .map(|fee| fee.projected_fee_cents)
        .sum();
    if projected > 0 {
        let _ = writeln!(text, "  Total remaining {}", money(Some(projected)));
    }
    if report.verified_projected_fees.is_empty() {
        let _ = writeln!(text, "  None");
    }
    for fee in &report.verified_projected_fees {
        let _ = writeln!(
            text,
            "  {} · {} · {}",
            fee.project,
            money(Some(fee.projected_fee_cents)),
            fee.basis
        );
    }
    if !report.unverified_fees.is_empty() {
        let _ = writeln!(text, "\nFees awaiting verification");
        for fee in &report.unverified_fees {
            let _ = writeln!(text, "  {} · {}", fee.project, fee.basis);
        }
    }
    if let Some(coverage) = &report.plan_coverage {
        let _ = writeln!(text, "\nLegal Plan coverage");
        let _ = writeln!(
            text,
            "  Verified hourly ceilings {} · Remaining {} · Unverified Projects {}",
            money(Some(coverage.verified_ceiling_cents)),
            money(Some(coverage.verified_remaining_cents)),
            coverage.unverified_projects,
        );
        for project in &coverage.projects {
            let _ = writeln!(
                text,
                "  {} · Ceiling {} · Recorded {} · Filed {} · Remaining {}",
                project.project,
                money(project.ceiling_cents),
                money(Some(project.recorded_cents)),
                money(Some(project.claimed_cents)),
                money(project.remaining_cents),
            );
        }
    }
    if !report.contingency.is_empty() {
        let _ = writeln!(text, "\nContingency fees");
        for matter in &report.contingency {
            write_contingency(&mut text, matter);
        }
    }
    write_claim_group(&mut text, "Other Legal Plan Claims", &report.other_claims);
    text
}

fn write_claim_group(text: &mut String, heading: &str, claims: &[ClaimBilling]) {
    if claims.is_empty() {
        return;
    }
    let _ = writeln!(text, "\n{heading}");
    for claim in claims {
        let _ = writeln!(
            text,
            "  {} · {} · {}",
            claim.project, claim.benefit, claim.id
        );
        write_claim(text, claim);
    }
}

fn write_actions(text: &mut String, actions: &[BillingAction]) {
    let _ = writeln!(text, "Needs my action");
    if actions.is_empty() {
        let _ = writeln!(text, "  None");
    }
    for action in actions {
        match action {
            BillingAction::Claim(claim) => {
                if let Some(action) = &claim.next_action {
                    let _ = writeln!(
                        text,
                        "  {} · {} · {} · {action}",
                        claim.project, claim.benefit, claim.id
                    );
                }
                write_claim(text, claim);
            }
            BillingAction::PendingAnnotation {
                project,
                change_id,
                performed_on,
                next_action,
                ..
            } => {
                let _ = writeln!(
                    text,
                    "  {project} · {performed_on} · {change_id} · {next_action}"
                );
            }
            BillingAction::PendingProposals {
                project,
                next_action,
                ..
            }
            | BillingAction::UnallocatedWork {
                project,
                next_action,
            } => {
                let _ = writeln!(text, "  {project} · {next_action}");
            }
        }
    }
}

fn write_claim(text: &mut String, claim: &ClaimBilling) {
    let _ = writeln!(
        text,
        "    {} · {} · Projected fee {} · Filed {} · Approved outstanding {} · Net cash received {}",
        claim.performed_on,
        claim.status,
        money(claim.projected_fee_cents),
        money(claim.filed_cents.map(i64::from)),
        money(claim.approved_outstanding_cents),
        money(Some(claim.net_cash_received_cents))
    );
    if let Some(filing) = &claim.filing {
        if let (Some(used), Some(remaining)) = (
            filing.covered_minutes_used,
            filing.covered_minutes_remaining,
        ) {
            let _ = writeln!(
                text,
                "    {used} covered min used · {remaining} covered min remaining"
            );
        }
        let _ = write!(text, "    ");
        if let Some(on) = filing.fileable_on {
            let _ = write!(text, "Fileable from {on} · ");
        }
        if let Some(due_on) = filing.due_on {
            let _ = write!(text, "File by {due_on} · ");
        }
        let _ = writeln!(
            text,
            "File with {} · Filer {}",
            filing.destination, filing.filer
        );
    }
}

fn percent(basis_points: i32) -> String {
    format!("{}.{:02}%", basis_points / 100, basis_points % 100)
}

fn write_contingency(text: &mut String, matter: &ContingencyBilling) {
    let cost_timing = match matter.costs_deducted.as_str() {
        "before_fee" => "before calculating the fee",
        "after_fee" => "after calculating the fee",
        other => other,
    };
    let _ = writeln!(
        text,
        "  {} · agreement {} effective {} · costs deducted {} · recovery basis {}",
        matter.project,
        matter.fee_agreement_notation_id,
        matter.effective_on,
        cost_timing,
        matter.recovery_basis,
    );
    for tier in &matter.tiers {
        let _ = writeln!(
            text,
            "    From {} · fee {}",
            tier.stage,
            percent(tier.fee_bps)
        );
    }
    if let Some(rate) = matter.hybrid_rate_cents_per_hour {
        let _ = writeln!(
            text,
            "    Hybrid hourly rate {}",
            money(Some(i64::from(rate)))
        );
    }
    if let Some(on) = matter.estimate_recorded_on {
        let stale = if matter.stale_estimate {
            " · newer Case Stage"
        } else {
            ""
        };
        let _ = writeln!(text, "    Outcome Estimate {on}{stale}");
    }
    if matter.outcomes.is_empty() {
        let _ = writeln!(text, "    No recovery scenarios recorded");
    }
    for scenario in &matter.outcomes {
        let outcome = match scenario.outcome.as_str() {
            "win_at_trial" => "Win at trial",
            "settle" => "Settlement",
            "lose" => "Loss",
            other => other,
        };
        if matter.fee_received_cents.is_some() {
            if scenario.probability_bps > 0 {
                let _ = writeln!(
                    text,
                    "    Recorded outcome · {outcome} · gross recovery {}",
                    money(scenario.gross_recovery_cents)
                );
            }
            continue;
        }
        let _ = writeln!(
            text,
            "    {outcome} · {} likelihood · gross recovery {} · fee {} ({})",
            percent(scenario.probability_bps),
            money(scenario.gross_recovery_cents),
            percent(scenario.fee_bps),
            money(scenario.fee_cents)
        );
    }
    if matter.fee_received_cents.is_some() {
        let _ = writeln!(
            text,
            "    Fee received {} · Costs recovered {}",
            money(matter.fee_received_cents),
            money(matter.costs_recovered_cents)
        );
    } else {
        let _ = writeln!(
            text,
            "    Projected contingency fee {} · Expected cash including cost recovery {}",
            money(matter.projected_fee_cents),
            money(matter.expected_cash_cents)
        );
    }
}

#[derive(clap::Subcommand)]
pub enum StripeCustomers {
    /// Report unlinked Customers, drift, and duplicate email groups without writing.
    Reconcile {
        #[arg(long)]
        firm: uuid::Uuid,
    },
}

/// Read the authorized Firm's private Stripe Customer report.
pub async fn stripe_customers(
    host: Option<&str>,
    action: StripeCustomers,
) -> std::process::ExitCode {
    let StripeCustomers::Reconcile { firm } = action;
    let result = async {
        let (base, token) = crate::remote::resolve(host)?;
        let response = crate::remote::authenticated_client_builder(&base)?
            .build()?
            .get(format!(
                "{base}/app/api/firms/{firm}/stripe/customers/reconcile"
            ))
            .timeout(std::time::Duration::from_secs(120))
            .bearer_auth(token)
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        anyhow::ensure!(
            status.is_success(),
            "{}",
            crate::remote::server_error(status, &body)
        );
        let report: serde_json::Value = serde_json::from_str(&body)?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        anyhow::ensure!(
            report["unavailable_accounts"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "some configured Stripe accounts were unavailable"
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if let Err(error) = result {
        eprintln!("navigator firm stripe-customers: {error:#}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claim(next_action: Option<&str>, filing: &serde_json::Value) -> serde_json::Value {
        json!({
            "project": "sample-estate",
            "id": "00000000-0000-0000-0000-000000000001",
            "benefit": "Will preparation",
            "performed_on": "2026-11-02",
            "status": "completed",
            "next_action": next_action,
            "projected_fee_cents": 12_550,
            "filed_cents": null,
            "approved_outstanding_cents": -125,
            "net_cash_received_cents": 0,
            "filing": filing,
        })
    }

    #[test]
    fn money_signs_and_pads_cents_and_names_unknown_amounts() {
        assert_eq!(money(Some(0)), "$0.00");
        assert_eq!(money(Some(-105)), "-$1.05");
        assert_eq!(money(Some(123_456)), "$1234.56");
        assert_eq!(money(None), "unknown");
        assert_eq!(percent(3333), "33.33%");
    }

    #[test]
    #[allow(clippy::too_many_lines)] // One report reaches every section.
    fn a_full_report_renders_every_section_in_order() {
        let filing = json!({
            "status": "ready", "destination": "carrier portal", "filer": "attorney",
            "due_on": "2026-12-31", "fileable_on": "2026-11-03",
            "covered_minutes_used": 90, "covered_minutes_remaining": 30
        });
        let report: BillingReport = serde_json::from_value(json!({
            "needs_my_action": [
                claim(Some("File the claim"), &filing),
                {"project": "sample-litigation", "pending_proposals": 2,
                 "next_action": "Review proposals"},
                {"project": "sample-divorce", "next_action": "Allocate work"},
            ],
            "accruing_claims": [claim(None, &json!({
                "status": "accruing", "destination": "email", "filer": "Handling lawyer",
                "due_on": null, "fileable_on": null,
                "covered_minutes_used": null, "covered_minutes_remaining": null
            }))],
            "my_time": [],
            "project_time": [{
                "project": "sample-estate", "id": "00000000-0000-0000-0000-000000000002",
                "performed_on": "2026-11-01", "minutes": 45, "description": "Drafting",
                "status": "recorded", "backfilled": true,
                "timekeeper": "00000000-0000-0000-0000-000000000003"
            }],
            "verified_projected_fees": [
                {"project": "sample-estate", "basis": "flat fee", "projected_fee_cents": 50_000}
            ],
            "unverified_fees": [{"project": "sample-transactional", "basis": "hourly"}],
            "plan_coverage": {
                "projects": [{"project": "sample-estate", "benefit": "Wills",
                    "ceiling_cents": 100_000, "recorded_cents": 20_000,
                    "claimed_cents": 10_000, "remaining_cents": null}],
                "verified_ceiling_cents": 100_000,
                "verified_remaining_cents": 80_000,
                "unverified_projects": 1
            },
            "contingency": [
                {
                    "project": "sample-litigation",
                    "fee_agreement_notation_id": "00000000-0000-0000-0000-000000000004",
                    "effective_on": "2026-01-01", "costs_deducted": "after_fee",
                    "recovery_basis": "estimate",
                    "tiers": [{"stage": "Filing", "fee_bps": 2500}],
                    "hybrid_rate_cents_per_hour": 15_000,
                    "estimate_recorded_on": "2026-06-01", "stale_estimate": true,
                    "outcomes": [
                        {"outcome": "win_at_trial", "probability_bps": 2000,
                         "gross_recovery_cents": 1_000_000, "fee_bps": 3333, "fee_cents": 333_300},
                        {"outcome": "settle", "probability_bps": 6000,
                         "gross_recovery_cents": 400_000, "fee_bps": 2500, "fee_cents": 100_000},
                        {"outcome": "lose", "probability_bps": 2000,
                         "gross_recovery_cents": 0, "fee_bps": 0, "fee_cents": 0},
                        {"outcome": "remand", "probability_bps": 0,
                         "gross_recovery_cents": null, "fee_bps": 0, "fee_cents": null}
                    ],
                    "projected_fee_cents": 126_660, "expected_cash_cents": 130_000,
                    "fee_received_cents": null, "costs_recovered_cents": null
                },
                {
                    "project": "sample-divorce",
                    "fee_agreement_notation_id": "00000000-0000-0000-0000-000000000005",
                    "effective_on": "2026-02-01", "costs_deducted": "split",
                    "recovery_basis": "recorded", "tiers": [],
                    "hybrid_rate_cents_per_hour": null, "estimate_recorded_on": "2026-07-01",
                    "stale_estimate": false,
                    "outcomes": [
                        {"outcome": "settle", "probability_bps": 10_000,
                         "gross_recovery_cents": 200_000, "fee_bps": 2500, "fee_cents": 50_000},
                        {"outcome": "lose", "probability_bps": 0,
                         "gross_recovery_cents": 0, "fee_bps": 0, "fee_cents": 0}
                    ],
                    "projected_fee_cents": null, "expected_cash_cents": null,
                    "fee_received_cents": 50_000, "costs_recovered_cents": 1_200
                }
            ],
            "other_claims": [claim(None, &serde_json::Value::Null)]
        }))
        .unwrap();
        let text = render(&report);
        for expected in [
            "  sample-estate · Will preparation · 00000000-0000-0000-0000-000000000001 · File the claim",
            "Projected fee $125.50 · Filed unknown · Approved outstanding -$1.25 · Net cash received $0.00",
            "    90 covered min used · 30 covered min remaining",
            "    Fileable from 2026-11-03 · File by 2026-12-31 · File with carrier portal · Filer attorney",
            "    File with email · Filer Handling lawyer",
            "  sample-litigation · Review proposals",
            "  sample-divorce · Allocate work",
            "\nAccruing\n",
            "\nProject time\n",
            "45 min · recorded · 00000000-0000-0000-0000-000000000002 · Drafting · backfilled · timekeeper 00000000-0000-0000-0000-000000000003",
            "  Total remaining $500.00",
            "  sample-estate · $500.00 · flat fee",
            "Fees awaiting verification\n  sample-transactional · hourly",
            "Verified hourly ceilings $1000.00 · Remaining $800.00 · Unverified Projects 1",
            "  sample-estate · Ceiling $1000.00 · Recorded $200.00 · Filed $100.00 · Remaining unknown",
            "costs deducted after calculating the fee · recovery basis estimate",
            "    From Filing · fee 25.00%",
            "    Hybrid hourly rate $150.00",
            "    Outcome Estimate 2026-06-01 · newer Case Stage",
            "    Win at trial · 20.00% likelihood · gross recovery $10000.00 · fee 33.33% ($3333.00)",
            "    Settlement · 60.00% likelihood",
            "    Loss · 20.00% likelihood",
            "    remand · 0.00% likelihood · gross recovery unknown",
            "Projected contingency fee $1266.60 · Expected cash including cost recovery $1300.00",
            "costs deducted split",
            "    Outcome Estimate 2026-07-01\n",
            "    Recorded outcome · Settlement · gross recovery $2000.00",
            "    Fee received $500.00 · Costs recovered $12.00",
            "\nOther Legal Plan Claims\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        assert!(!text.contains("Recorded outcome · Loss"));
        assert!(text.find("Needs my action") < text.find("Accruing"));
        assert!(text.find("Contingency fees") < text.find("Other Legal Plan Claims"));
    }

    #[test]
    fn an_empty_report_says_none_where_a_lawyer_would_look() {
        let text = render(&BillingReport::default());
        assert!(text.starts_with("Needs my action\n  None\n"));
        assert!(text.contains("My time\n  No Time Entries or pending Billing Annotations"));
        assert!(text.contains("Verified projected fees for completed work\n  None"));
        assert!(!text.contains("Total remaining"));
        assert!(!text.contains("Contingency fees"));
        assert!(!text.contains("Legal Plan coverage"));
    }

    #[test]
    fn finish_reports_success_and_failure_exit_codes() {
        assert_eq!(finish("billing", Ok("ok\n".into())), ExitCode::SUCCESS);
        assert_eq!(
            finish("billing", Err(anyhow!("refused"))),
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn read_renders_text_or_json_and_names_a_refusal() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let body = serde_json::to_value(BillingReport::default()).unwrap();
        Mock::given(method("GET"))
            .and(path("/app/api/billing"))
            .and(header("Authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&body))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/refused"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/garbled"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;
        let route = format!("{}/app/api/billing", server.uri());
        let text = read(&route, "test-token", false).await.unwrap();
        assert!(text.starts_with("Needs my action"));
        let json = read(&route, "test-token", true).await.unwrap();
        assert!(json.contains("\"needs_my_action\": []"));
        let refused = read(&format!("{}/app/api/refused", server.uri()), "t", false)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("billing report refused (403"));
        let garbled = read(&format!("{}/app/api/garbled", server.uri()), "t", false)
            .await
            .unwrap_err();
        assert!(format!("{garbled:#}").contains("read billing report"));
    }

    #[test]
    fn pending_annotations_and_an_estimate_free_matter_render_their_rows() {
        let report: BillingReport = serde_json::from_value(json!({
            "needs_my_action": [{
                "project": "sample-litigation",
                "annotation_id": "00000000-0000-0000-0000-000000000006",
                "change_id": "synthetic-change", "performed_on": "2026-11-20",
                "next_action": "Review staged time"
            }],
            "my_time": [{
                "project": "sample-litigation", "id": "00000000-0000-0000-0000-000000000007",
                "performed_on": "2026-11-21", "minutes": 6, "description": "Call",
                "status": "staged"
            }],
            "verified_projected_fees": [], "unverified_fees": [], "other_claims": [],
            "contingency": [{
                "project": "sample-litigation",
                "fee_agreement_notation_id": "00000000-0000-0000-0000-000000000008",
                "effective_on": "2026-01-01", "costs_deducted": "before_fee",
                "recovery_basis": "no_estimate", "tiers": [],
                "hybrid_rate_cents_per_hour": null, "estimate_recorded_on": null,
                "stale_estimate": false, "outcomes": [], "projected_fee_cents": null,
                "expected_cash_cents": null, "fee_received_cents": null,
                "costs_recovered_cents": null
            }]
        }))
        .unwrap();
        let text = render(&report);
        assert!(text
            .contains("  sample-litigation · 2026-11-20 · synthetic-change · Review staged time"));
        assert!(text.contains("\nMy time\n  sample-litigation · 2026-11-21 · 6 min · staged"));
        assert!(!text.contains("backfilled"));
        assert!(text.contains("costs deducted before calculating the fee"));
        assert!(text.contains("    No recovery scenarios recorded"));
        assert!(text.contains("Projected contingency fee unknown"));
    }

    #[tokio::test]
    async fn the_personal_and_project_commands_read_the_signed_in_deployment() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let project_id = uuid::Uuid::new_v4();
        let body = serde_json::to_value(BillingReport::default()).unwrap();
        for route in [
            "/app/api/billing".to_owned(),
            format!("/app/api/projects/{project_id}/billing"),
        ] {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(200).set_body_json(&body))
                .expect(1)
                .mount(&server)
                .await;
        }
        assert_eq!(personal(Some(&base), true).await, ExitCode::SUCCESS);
        assert_eq!(
            project(Some(&base), Some(&project_id.to_string()), false, None).await,
            ExitCode::SUCCESS
        );
        let other = format!("{base}/elsewhere");
        assert_eq!(personal(Some(&other), false).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn stripe_reconciliation_fails_on_a_refusal_or_an_unavailable_account() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let firm = uuid::Uuid::new_v4();
        let route = format!("/app/api/firms/{firm}/stripe/customers/reconcile");
        for (status, report, expected) in [
            (200, json!({"unavailable_accounts": []}), ExitCode::SUCCESS),
            (
                200,
                json!({"unavailable_accounts": ["acct_synthetic"]}),
                ExitCode::FAILURE,
            ),
            (403, json!({"error": "forbidden"}), ExitCode::FAILURE),
        ] {
            let server = MockServer::start().await;
            let base = server.uri();
            let _login = crate::test_paths::stored_login(&base);
            Mock::given(method("GET"))
                .and(path(route.clone()))
                .respond_with(ResponseTemplate::new(status).set_body_json(report))
                .expect(1)
                .mount(&server)
                .await;
            let action = StripeCustomers::Reconcile { firm };
            assert_eq!(stripe_customers(Some(&base), action).await, expected);
        }
    }
}
