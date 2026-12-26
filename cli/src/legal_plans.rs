//! `navigator legal-plans` — a Firm's Legal Plans (where each is logged into,
//! who to call, its service levels) — and `navigator project legal-plan`,
//! which links one matter to its plan by Plan Case Number. The plans are Firm
//! data held by the deployment, never by this repository
//! (`docs/legal-plans.md`).
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::NaiveDate;
use clap::{Args, Subcommand, ValueEnum};
use model::plan_benefit::{PlanBenefitTerms, PlanCapShape};
use model::plan_filing::PlanBillingConfiguration;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    projects::{project_target, surfaces},
    remote,
};

#[path = "legal_plan_claim_forms.rs"]
mod claim_forms;
#[path = "legal_plan_payments.rs"]
pub mod payments;
#[path = "legal_plan_portal.rs"]
pub mod portal;

#[derive(Subcommand)]
pub enum LegalPlansCmd {
    /// The Firm's plans: portal, contact, and service levels.
    List,
    /// Report the last 12 months of Firm practice activity, receipts, and plan economics.
    PracticeEconomics {
        /// Print machine-readable totals and evidence coverage.
        #[arg(long)]
        json: bool,
    },
    /// Review completed work and unpaid claims, grouped by Legal Plan.
    Collections {
        /// Read Firm-wide totals without Project details (requires Firm plan-metrics access).
        #[arg(long)]
        totals_only: bool,
        /// Show each carrier’s count and verified dollars awaiting filing review.
        #[arg(long)]
        filing_review: bool,
        /// Omit claim amounts from the filing-review table.
        #[arg(long, requires = "filing_review")]
        counts_only: bool,
    },
    /// Report what each plan and its member owe on every plan matter, claimed or not.
    Billable {
        /// Print the machine-readable report.
        #[arg(long)]
        json: bool,
        /// Show only matters with terms still to verify. Plan totals cover all visible matters.
        #[arg(long)]
        missing_terms: bool,
    },
    /// Match a provider's payments to the Firm's claims by claim number.
    Payments {
        #[command(subcommand)]
        action: payments::Action,
    },
    /// Register a plan and effective-dated rules from a private YAML file.
    Configure {
        /// Read the policy at this explicit path.
        #[arg(long)]
        file: PathBuf,
        /// Verify the policy against the Firm without saving it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Manage the Firm's approved blank ARAG claim form versions.
    ClaimForms {
        /// Legal Plan UUID in this Firm.
        #[arg(long)]
        plan: Uuid,
        #[command(subcommand)]
        action: claim_forms::Action,
    },
    /// Sign in to a plan's provider portal: enroll the account once, then
    /// open the portal with origin-bound autofill from the macOS Keychain.
    Portal {
        /// The plan's name, as `list` shows it.
        #[arg(long)]
        plan: String,
        #[command(subcommand)]
        action: portal::Action,
    },
    /// Record where and how a plan takes its claims, for the claim packet.
    ClaimFiling {
        /// The plan's name, as `list` shows it.
        #[arg(long)]
        plan: String,
        /// The claims email address or portal URL.
        #[arg(long)]
        file_with: String,
        /// The claim email's subject; `{case_number}` is replaced.
        #[arg(long)]
        subject: Option<String>,
        /// A separate address the itemized invoice goes to.
        #[arg(long)]
        invoice_to: Option<String>,
        /// The plan's name for its claim form.
        #[arg(long)]
        form_title: Option<String>,
        /// Proof to include, in order. Repeat for each.
        #[arg(long, value_enum)]
        proof: Vec<ClaimProof>,
    },
    /// Set the logo lawyers see on every matter linked to the plan. Publish
    /// the image first with `navigator site asset upload`.
    #[command(group(clap::ArgGroup::new("logo").required(true).args(["asset", "clear"])))]
    Logo {
        /// The plan's name, as `list` shows it.
        #[arg(long)]
        plan: String,
        /// The published image's key, for example `brand/plans/example.svg`.
        #[arg(long)]
        asset: Option<String>,
        /// Remove the logo; matters show the plan's name.
        #[arg(long)]
        clear: bool,
    },
    /// Add a plan to the Firm's vocabulary.
    Create {
        /// The plan's name, unique in the Firm, for example `ARAG`.
        #[arg(long)]
        name: String,
        /// Where the Firm logs in to accept cases and file claims.
        #[arg(long)]
        portal: Option<String>,
        /// The plan's provider-support contact: email, phone, hours.
        #[arg(long)]
        contact: Option<String>,
        /// Optional carrier response window in elapsed hours. Defaults to one business day.
        #[arg(long)]
        acceptance_sla_hours: Option<i32>,
        /// Optional carrier completion term in days. Omit for an open-ended matter.
        #[arg(long)]
        turnaround_sla_days: Option<i32>,
        /// What the plan asks the Firm to report, and how often.
        #[arg(long)]
        reporting_requirements: Option<String>,
    },
}

#[derive(Clone, Copy, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ClaimProof {
    EngagementLetter,
    FiledDocument,
}

/// The plan fields `navigator project legal-plan set` may change. An absent
/// flag keeps the value; an empty one (`--case-number ""`) clears it.
#[derive(Args, Debug, Default)]
pub struct PlanFields {
    /// One of the Firm's plan names, for example `ARAG`. `navigator
    /// legal-plans --firm <firm> list` shows them; `create` adds one.
    #[arg(long)]
    pub plan: Option<String>,
    /// The plan's own number for this referral (the ARAG `CaseAssist`
    /// number, the `LegalEASE` member case), as the plan prints it.
    #[arg(long)]
    pub case_number: Option<String>,
    /// The plan's member identifier.
    #[arg(long)]
    pub member_id: Option<String>,
    /// The benefit code the plan assigned.
    #[arg(long)]
    pub benefit_code: Option<String>,
    /// Verified benefit shape: hourly-cap, dollar-cap, contested-uncontested, consult-only, or flat-fee.
    #[arg(long)]
    pub cap_shape: Option<PlanCapShape>,
    /// Dollar cap, flat fee, or uncontested cap, in cents.
    #[arg(long, requires = "cap_shape")]
    pub cap_cents: Option<i32>,
    /// Hourly cap, in minutes.
    #[arg(long, requires = "cap_shape")]
    pub cap_minutes: Option<i32>,
    /// Contested cap, in cents, when the plan gives both caps.
    #[arg(long, requires = "cap_shape")]
    pub contested_cap_cents: Option<i32>,
    /// Verified plan rate, in cents per hour.
    #[arg(long, requires = "cap_shape")]
    pub plan_rate_cents_per_hour: Option<i32>,
    /// Verified paralegal rate, in cents per hour.
    #[arg(long, requires = "cap_shape")]
    pub paralegal_rate_cents_per_hour: Option<i32>,
    /// Verified member-paid rate for separately agreed uncovered work, in cents per hour.
    #[arg(long, requires = "cap_shape")]
    pub member_rate_cents_per_hour: Option<i32>,
    /// `document_review`, `letter`, `uncontested_divorce`, `court_appearance`,
    /// `contested_divorce`, `custody`, `probate`, `post_divorce`, `adoption`,
    /// `conservatorship`, or `school_proceedings`.
    #[arg(long)]
    pub matter_type: Option<String>,
    /// Lowercase jurisdiction code, for example `nv`.
    #[arg(long)]
    pub state: Option<String>,
    /// When the plan's case request arrived (YYYY-MM-DD).
    #[arg(long)]
    pub assigned_on: Option<String>,
    /// When the Firm accepted the case (YYYY-MM-DD).
    #[arg(long)]
    pub accepted_on: Option<String>,
    /// When the matter closed for plan reporting (YYYY-MM-DD).
    #[arg(long)]
    pub closed_on: Option<String>,
}

impl PlanFields {
    /// The `PATCH` body: only the flags given, under the API's names.
    fn patch(&self) -> Result<Map<String, Value>> {
        let mut body: Map<String, Value> = [
            ("legal_plan", &self.plan),
            ("plan_case_number", &self.case_number),
            ("plan_member_id", &self.member_id),
            ("benefit_code", &self.benefit_code),
            ("plan_matter_type", &self.matter_type),
            ("plan_state", &self.state),
            ("plan_assigned_on", &self.assigned_on),
            ("plan_accepted_on", &self.accepted_on),
            ("plan_closed_on", &self.closed_on),
        ]
        .into_iter()
        .filter_map(|(key, value)| value.as_ref().map(|v| (key.to_string(), v.clone().into())))
        .collect();
        if let Some(cap_shape) = self.cap_shape {
            let terms = PlanBenefitTerms {
                cap_shape,
                cap_cents: self.cap_cents,
                cap_minutes: self.cap_minutes,
                contested_cap_cents: self.contested_cap_cents,
                plan_rate_cents_per_hour: self.plan_rate_cents_per_hour,
                paralegal_rate_cents_per_hour: self.paralegal_rate_cents_per_hour,
                member_rate_cents_per_hour: self.member_rate_cents_per_hour,
            };
            terms.validate().map_err(|diagnostic| anyhow!(diagnostic))?;
            body.insert("benefit_terms".into(), serde_json::to_value(terms)?);
        }
        Ok(body)
    }
}

async fn call(request: reqwest::RequestBuilder, action: &str) -> Result<Value> {
    call_within(request, action, Duration::from_secs(30)).await
}

/// [`call`] with its own deadline: a later `timeout` on the builder replaces
/// an earlier one, so a slow render must pass its deadline here.
async fn call_within(
    request: reqwest::RequestBuilder,
    action: &str,
    timeout: Duration,
) -> Result<Value> {
    let response = crate::remote::send(request.timeout(timeout))
        .await
        .with_context(|| format!("{action} legal plan"))?;
    let status = response.status();
    let body = response.text().await.context("read legal plan response")?;
    if !status.is_success() {
        return Err(anyhow!("legal plan {action} refused: {status} {body}"));
    }
    serde_json::from_str(&body).context("parse legal plan response")
}

fn finish(command: &str, result: Result<Value>) -> ExitCode {
    crate::billing::finish(
        command,
        result.map(|value| serde_json::to_string_pretty(&value).unwrap_or_default()),
    )
}

pub async fn run(firm: String, host: Option<String>, action: LegalPlansCmd) -> ExitCode {
    let print_practice = matches!(action, LegalPlansCmd::PracticeEconomics { json: false });
    let print_billable = matches!(action, LegalPlansCmd::Billable { json: false, .. });
    let missing_terms = matches!(
        action,
        LegalPlansCmd::Billable {
            missing_terms: true,
            ..
        }
    );
    let filing_review = matches!(
        action,
        LegalPlansCmd::Collections {
            filing_review: true,
            ..
        }
    );
    let counts_only = matches!(
        action,
        LegalPlansCmd::Collections {
            counts_only: true,
            ..
        }
    );
    let result = async {
        let (base, token) = remote::resolve(host.as_deref())?;
        firm_command(&base, &token, &firm, action).await
    }
    .await;
    if filing_review {
        return crate::billing::finish(
            "legal-plans",
            result.and_then(|value| render_filing_review(&value, counts_only)),
        );
    }
    let result = if missing_terms {
        result.map(filter_missing_terms)
    } else {
        result
    };
    if print_billable {
        return crate::billing::finish("legal-plans", result.map(|value| render_billable(&value)));
    }
    if print_practice {
        return crate::billing::finish(
            "legal-plans",
            result.map(|value| render_practice_economics(&value)),
        );
    }
    finish("legal-plans", result)
}

fn filter_missing_terms(mut report: Value) -> Value {
    for totals in report["plans"]
        .as_object_mut()
        .into_iter()
        .flat_map(|plans| plans.values_mut())
    {
        if let Some(matters) = totals["matters"].as_array_mut() {
            matters.retain(|matter| matter["status"] == "missing_terms");
        }
    }
    report
}

fn render_practice_economics(report: &Value) -> String {
    use comfy_table::Table;
    use std::fmt::Write as _;

    fn table(report: &Value, section: &str, columns: &[(&str, &str)]) -> Table {
        let mut table = Table::new();
        table.set_header(columns.iter().map(|(_, title)| *title));
        for row in report[section].as_array().into_iter().flatten() {
            table.add_row(columns.iter().map(|(field, _)| {
                row[field]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| {
                        row[field].as_i64().map(|number| {
                            if field.contains("cents") {
                                crate::billing::money(Some(number))
                            } else {
                                number.to_string()
                            }
                        })
                    })
                    .unwrap_or_else(|| "Unrecorded".to_owned())
            }));
        }
        table
    }

    let activity = table(
        report,
        "activity",
        &[
            ("practice", "Practice"),
            ("source", "Source"),
            ("opened", "Opened"),
            ("closed", "Closed"),
            ("inquiries", "Inquiries"),
        ],
    );
    let revenue = table(
        report,
        "revenue",
        &[
            ("practice", "Practice"),
            ("source", "Source"),
            ("recorded_as", "Record"),
            ("currency", "Currency"),
            ("billed_cents", "Billed"),
            ("collected_cents", "Collected"),
            ("unpriced_filings", "Unpriced filings"),
        ],
    );
    let plan_work = table(
        report,
        "plan_work",
        &[
            ("matter_type", "Matter type"),
            ("minutes", "Lawyer minutes"),
            ("plan_collections_cents", "Plan collections"),
            ("cents_per_hour", "Collected per hour"),
            (
                "contribution_cents_per_hour",
                "Collections less rate value per hour",
            ),
        ],
    );
    let mut text = format!(
        "Practice economics, {} through {}\n\n{activity}\n\n{revenue}\n\n{plan_work}\n",
        report["from"].as_str().unwrap_or_default(),
        report["through"].as_str().unwrap_or_default(),
    );
    for note in report["evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let _ = writeln!(text, "\n{note}");
    }
    text
}

/// One table per Legal Plan, a row per plan matter, then the plan's
/// confirmed totals. An amount the site could not settle prints `unknown`.
fn render_billable(report: &Value) -> String {
    use crate::billing::money;
    use comfy_table::Table;
    use std::fmt::Write as _;

    let mut text = String::new();
    for (plan, totals) in report["plans"].as_object().into_iter().flatten() {
        let mut table = Table::new();
        table.set_header([
            "Matter",
            "Plan case",
            "Logged",
            "Plan",
            "Member",
            "Expenses",
            "Status",
            "Missing terms",
        ]);
        for row in totals["matters"].as_array().into_iter().flatten() {
            let minutes = row["attorney_minutes"]
                .as_i64()
                .zip(row["paralegal_minutes"].as_i64())
                .map_or_else(
                    || "unknown".to_owned(),
                    |(attorney, paralegal)| {
                        format!(
                            "{}:{:02}",
                            (attorney + paralegal) / 60,
                            (attorney + paralegal) % 60
                        )
                    },
                );
            let missing: Vec<&str> = row["missing_terms"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            table.add_row([
                row["project"].as_str().unwrap_or_default().to_owned(),
                row["plan_case_number"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                minutes,
                money(row["plan_cents"].as_i64()),
                money(row["member_cents"].as_i64()),
                money(row["expenses_cents"].as_i64()),
                row["status"]
                    .as_str()
                    .unwrap_or("unknown")
                    .replace('_', " "),
                missing.join(", "),
            ]);
        }
        let _ = writeln!(
            text,
            "{plan}\n{table}\nConfirmed totals: {} ready to claim, {} accruing, {} member, {} expenses. \
             Matters with an unknown plan amount, left out of the totals: {}.\n",
            money(totals["ready_to_claim_cents"].as_i64()),
            money(totals["accruing_cents"].as_i64()),
            money(totals["member_cents"].as_i64()),
            money(totals["expenses_cents"].as_i64()),
            totals["unconfirmed_matters"].as_u64().unwrap_or_default(),
        );
    }
    if text.is_empty() {
        text.push_str("The Firm has no plan matters you can see.");
    }
    text
}

fn render_filing_review(report: &Value, counts_only: bool) -> Result<String> {
    use std::fmt::Write as _;

    let review = model::billing_report::FilingReview::deserialize(&report["filing_review"])
        .context("the site did not return complete filing-review totals")?;
    let mut text = String::from("Carrier   Claims awaiting filing review");
    if !counts_only {
        text.push_str("   Verified amount");
    }
    text.push('\n');
    for (carrier, total) in [("ARAG", review.arag), ("LegalEASE", review.legal_ease)]
        .into_iter()
        .chain(
            review
                .other_plans
                .iter()
                .map(|(name, total)| (name.as_str(), *total)),
        )
    {
        let count = total.eligible_unsubmitted_count;
        let _ = write!(text, "{carrier:<9} {count:>28}");
        if !counts_only {
            let amount = crate::billing::money(Some(total.eligible_unsubmitted_cents));
            let _ = write!(text, "   {amount:>15}");
        }
        text.push('\n');
    }
    Ok(text)
}

fn read_configuration(file: &Path) -> Result<PlanBillingConfiguration> {
    let content = std::fs::read(file).context("read private Legal Plan configuration")?;
    serde_yaml::from_slice(&content)
        .map_err(|_| anyhow!("invalid private Legal Plan configuration; check the YAML schema"))
}

async fn configure_plan(
    client: &reqwest::Client,
    route: &str,
    token: &str,
    file: &Path,
    dry_run: bool,
) -> Result<Value> {
    let configuration = read_configuration(file)?;
    let response = client
        .put(format!("{route}/configuration"))
        .query(&[("dry_run", dry_run)])
        .bearer_auth(token)
        .json(&configuration)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("request private Legal Plan configuration")?;
    let status = response.status();
    if !status.is_success() {
        return Err(anyhow!("Legal Plan configuration refused ({status})"));
    }
    Ok(json!({ "configuration": if dry_run { "validated" } else { "saved" } }))
}

/// `legal-plans portal`: resolve the Firm's plan, then run the local sign-in action.
async fn portal_command(
    client: &reqwest::Client,
    route: &str,
    token: &str,
    firm: Uuid,
    plan: &str,
    action: portal::Action,
) -> Result<Value> {
    let plans = call(client.get(route).bearer_auth(token), "list").await?;
    let row = plans
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(plan.trim()))
        })
        .ok_or_else(|| anyhow!("the Firm has no plan named {plan}"))?;
    let plan = portal::Plan {
        id: row["id"].as_str().context("the plan has no id")?.parse()?,
        name: row["name"].as_str().unwrap_or_default().to_owned(),
        portal: row["portal"].as_str().map(str::to_owned),
    };
    portal::run(
        firm,
        &plan,
        action,
        &portal::Bindings::default_location(),
        &portal::Keychain,
        &mut portal::Terminal,
        &crate::login::open_in_browser,
    )
}

async fn firm_command(base: &str, token: &str, firm: &str, action: LegalPlansCmd) -> Result<Value> {
    let firm = match Uuid::parse_str(firm) {
        Ok(id) => id,
        Err(_) => remote::resolve_firm(base, token, firm, None)
            .await
            .context("resolve Firm by name (pass a Firm UUID if you lack directory access)")?,
    };
    let route = format!("{base}/app/api/firms/{firm}/legal-plans");
    let client = reqwest::Client::new();
    match action {
        LegalPlansCmd::List => call(client.get(route).bearer_auth(token), "list").await,
        LegalPlansCmd::PracticeEconomics { .. } => {
            let route = format!("{base}/app/api/firms/{firm}/practice-economics");
            call(client.get(route).bearer_auth(token), "practice economics").await
        }
        LegalPlansCmd::Collections { totals_only, .. } => {
            let route = format!("{base}/app/api/firms/{firm}/legal-plan-collections");
            call(
                client
                    .get(route)
                    .query(&[("totals_only", totals_only)])
                    .bearer_auth(token),
                "collections",
            )
            .await
        }
        LegalPlansCmd::Billable { .. } => {
            let route = format!("{base}/app/api/firms/{firm}/legal-plan-billable");
            call(client.get(route).bearer_auth(token), "billable").await
        }

        LegalPlansCmd::Payments { action } => payments::run(base, token, firm, action).await,
        LegalPlansCmd::Configure { file, dry_run } => {
            configure_plan(&client, &route, token, &file, dry_run).await
        }
        LegalPlansCmd::ClaimForms { plan, action } => {
            claim_forms::run(base, token, &route, plan, action).await
        }
        LegalPlansCmd::Portal { plan, action } => {
            portal_command(&client, &route, token, firm, &plan, action).await
        }
        LegalPlansCmd::ClaimFiling {
            plan,
            file_with,
            subject,
            invoice_to,
            form_title,
            proof,
        } => {
            let id = plan_id(&client, &route, token, &plan).await?;
            let body = json!({
                "file_with": file_with, "subject": subject, "invoice_to": invoice_to,
                "form_title": form_title, "proof": proof,
            });
            call(
                client
                    .put(format!("{route}/{id}/claim-filing"))
                    .bearer_auth(token)
                    .json(&body),
                "claim filing",
            )
            .await
        }
        LegalPlansCmd::Logo { plan, asset, .. } => {
            let id = plan_id(&client, &route, token, &plan).await?;
            call(
                client
                    .put(format!("{route}/{id}/logo"))
                    .bearer_auth(token)
                    .json(&json!({ "logo_object_key": asset })),
                "logo",
            )
            .await
        }
        LegalPlansCmd::Create {
            name,
            portal,
            contact,
            acceptance_sla_hours,
            turnaround_sla_days,
            reporting_requirements,
        } => {
            let body = serde_json::json!({
                "name": name,
                "portal": portal,
                "contact": contact,
                "acceptance_sla_hours": acceptance_sla_hours,
                "turnaround_sla_days": turnaround_sla_days,
                "reporting_requirements": reporting_requirements,
            });
            call(client.post(route).bearer_auth(token).json(&body), "create").await
        }
    }
}

/// The id of the Firm's plan named `plan`, ignoring case.
async fn plan_id(client: &reqwest::Client, route: &str, token: &str, plan: &str) -> Result<String> {
    let plans = call(client.get(route).bearer_auth(token), "list").await?;
    plans
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(plan.trim()))
        })
        .and_then(|row| row["id"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("the Firm has no plan named {plan}"))
}

/// The Firm's plan contact address when `project` has a Legal Plan.
pub(crate) async fn contact_address(host: Option<&str>, project: &str) -> Result<Option<String>> {
    let (route, token, _) = project_route(host, Some(project)).await?;
    let plan = call(
        reqwest::Client::new()
            .get(format!("{route}/legal-plan"))
            .bearer_auth(token),
        "legal-plan",
    )
    .await?;
    Ok(plan["plan_contact_email"].as_str().map(str::to_owned))
}

/// The Project's API route, from `--project` or this checkout's
/// `navigator.yaml`.
pub(crate) async fn project_route(
    host: Option<&str>,
    project: Option<&str>,
) -> Result<(String, String, Uuid)> {
    let (host, project) = project_target(host, project)?;
    let (base, token) = remote::resolve(host.as_deref())?;
    let id = match Uuid::parse_str(&project) {
        Ok(id) => id,
        Err(_) => surfaces::resolve_project_id(&base, &token, &project).await?,
    };
    Ok((format!("{base}/app/api/projects/{id}"), token, id))
}

/// `navigator project legal-plan show`: the matter's plan, Plan Case
/// Number, and plan dates.
pub async fn show(host: Option<&str>, project: Option<&str>) -> ExitCode {
    let result = async {
        let (route, token, _) = project_route(host, project).await?;
        call(
            reqwest::Client::new()
                .get(format!("{route}/legal-plan"))
                .bearer_auth(token),
            "show",
        )
        .await
    }
    .await;
    finish("project legal-plan", result)
}

/// `navigator project legal-plan set`: change only the fields given.
pub async fn set(host: Option<&str>, project: Option<&str>, fields: &PlanFields) -> ExitCode {
    let result = async {
        let patch = fields.patch()?;
        if patch.is_empty() {
            return Err(anyhow!(
                "name at least one field to set, for example --case-number"
            ));
        }
        let (route, token, _) = project_route(host, project).await?;
        let updated = call(
            reqwest::Client::new()
                .patch(format!("{route}/legal-plan"))
                .bearer_auth(token)
                .json(&patch),
            "set",
        )
        .await?;
        if let Some(plan) = fields.plan.as_deref().filter(|_| project.is_none() && host.is_none()) {
            let name = if plan.trim().is_empty() && updated.get("legal_plan") == Some(&Value::Null) {
                None
            } else {
                Some(updated.pointer("/legal_plan/name").and_then(Value::as_str)
                    .context("the site did not return the Legal Plan name")?)
            };
            crate::projects::set::declare_legal_plan(
                &std::env::current_dir()?,
                updated["code"].as_str().context("the site did not return the Project code")?,
                name,
            )
            .context("the site updated the Legal Plan. Rerun from this Project checkout to write navigator.yaml")?;
        }
        Ok(updated)
    }
    .await;
    finish("project legal-plan", result)
}

#[derive(Subcommand)]
pub enum ClaimCmd {
    /// Read the Project's claim status.
    Status,
    /// Read whether the claim member's date of birth is on file and print the browser form link.
    MemberBirthDate,
    /// Prepare an editable initial-consultation claim from the approved blank and get its browser link.
    ConsultationDraft {
        /// Claim UUID printed by `claim work` or `claim status`.
        #[arg(long)]
        claim: Uuid,
        /// The current approved Claim Form version UUID.
        #[arg(long)]
        form: Uuid,
        /// Stable ID for this preparation request. Reuse it when retrying.
        #[arg(long)]
        request: Uuid,
    },
    /// Record completed work and its verified fee terms, if available.
    Work(ClaimWork),
    /// Record verified or updated coverage terms.
    Authorize {
        #[command(flatten)]
        claim: ExistingClaim,
        #[command(flatten)]
        terms: ClaimTerms,
    },
    /// Prepare covered work for the lawyer's manual filing.
    Prepare {
        #[command(flatten)]
        claim: ExistingClaim,
        /// Provider evidence that this capped-hours claim can be filed before its ordinary milestone.
        #[arg(long)]
        interim_authorization: Option<String>,
    },
    /// Check a claim before you submit it: the verified amount, fee shape,
    /// confirmed and itemized time, other claims on the case, the evidence
    /// ready to attach, and what still needs evidence. Writes nothing.
    Review {
        /// Claim UUID printed by 'claim work' or 'claim status'.
        #[arg(long)]
        claim: Uuid,
        /// The citation (ticket) number the case began with.
        #[arg(long, conflicts_with = "by_complaint")]
        citation: Option<String>,
        /// The case proceeds by complaint and has no separate citation.
        #[arg(long)]
        by_complaint: bool,
    },
    /// File the provider's original submission confirmation on the claim:
    /// records or matches the submission and completes the filing Deadline.
    Receipt(ClaimReceipt),
    /// Write the claim form, itemized invoice, and proof as one PDF, and file
    /// it on the Project linked to the claim.
    Packet {
        /// Claim UUID printed by 'claim work' or 'claim status'.
        #[arg(long)]
        claim: Uuid,
        /// Where to write the PDF.
        #[arg(long)]
        out: std::path::PathBuf,
    },
    /// Confirm an already-filed claim, by the provider's reference or, for a
    /// claim filed by email, the sent message's id.
    #[command(visible_alias = "file")]
    Submit(ClaimSubmission),
    /// Associate several prepared work entries with one verified provider filing.
    Group {
        #[command(flatten)]
        claim: ExistingClaim,
        /// Claim reference from the provider's filing confirmation.
        #[arg(long)]
        provider_reference: String,
        /// Total on the provider's filing confirmation in cents.
        #[arg(long)]
        claimed_cents: i32,
        /// Allocation as `CLAIM_UUID=CENTS`. Include the primary claim and every other entry.
        #[arg(long, required = true, value_parser = parse_claim_allocation)]
        allocation: Vec<(Uuid, i32)>,
    },
    /// Record the provider's reference for a claim filed without one.
    Reference {
        #[command(flatten)]
        claim: ExistingClaim,
        /// Claim reference from the provider.
        #[arg(long)]
        provider_reference: String,
    },
    /// Confirm a corrected filing for the same claim.
    Correct(ClaimCorrection),
    /// Record the provider's approval.
    Approve(ClaimAmountEvidence),
    /// Record the provider's denial.
    Deny {
        #[command(flatten)]
        claim: ExistingClaim,
        /// Identifier of the provider decision.
        #[arg(long)]
        reference: String,
    },
    /// Confirm an actual payment; a claim can have several remittance lines.
    #[command(visible_alias = "record-payment")]
    Pay(ClaimAmountEvidence),
    /// Confirm a refund or payment reversal.
    Reverse(ClaimAmountEvidence),
    /// Apply one lawyer-confirmed claim event from a private JSON file or stdin.
    Record {
        /// JSON file path, or '-' for stdin.
        #[arg(long)]
        input: std::path::PathBuf,
    },
}

#[derive(Args)]
pub struct ExistingClaim {
    /// Claim UUID printed by 'claim work' or 'claim status'.
    #[arg(long)]
    claim: Uuid,
    /// Date of the event (YYYY-MM-DD).
    #[arg(long)]
    on: NaiveDate,
}

fn parse_claim_allocation(input: &str) -> Result<(Uuid, i32), String> {
    let (id, cents) = input
        .split_once('=')
        .ok_or_else(|| "enter the allocation as CLAIM_UUID=CENTS".to_owned())?;
    let id = id.parse().map_err(|_| "enter a claim UUID".to_owned())?;
    let cents = cents
        .parse::<i32>()
        .ok()
        .filter(|cents| *cents > 0)
        .ok_or_else(|| "enter positive cents for the allocation".to_owned())?;
    Ok((id, cents))
}

#[derive(Args)]
pub struct ClaimSubmission {
    #[command(flatten)]
    claim: ExistingClaim,
    /// Claim reference from the provider's filing confirmation.
    #[arg(long, required_unless_present = "sent_message")]
    provider_reference: Option<String>,
    /// For a claim filed by email: the sent message's id (Gmail's message
    /// id). The claim shows as filed; add the provider's reference later
    /// with `reference`.
    #[arg(long)]
    sent_message: Option<String>,
    /// Filed amount in cents, if confirmed.
    #[arg(long)]
    claimed_cents: Option<i32>,
}

#[derive(Args)]
pub struct ClaimReceipt {
    /// Claim UUID printed by 'claim work' or 'claim status'.
    #[arg(long)]
    claim: Uuid,
    /// The filed date the confirmation shows (YYYY-MM-DD).
    #[arg(long)]
    on: NaiveDate,
    /// The claim reference on the confirmation.
    #[arg(long)]
    provider_reference: String,
    /// The filed amount in cents, when the confirmation shows one.
    #[arg(long)]
    filed_cents: Option<i32>,
    /// The confirmation email's message id, when it arrived by email.
    #[arg(long)]
    message_id: Option<String>,
    /// The original confirmation: a PDF, PNG or JPEG screenshot, saved
    /// email (.eml), or saved page (.html).
    #[arg(long)]
    file: std::path::PathBuf,
}

impl ClaimReceipt {
    fn body(&self) -> Result<Value> {
        use base64::Engine as _;
        let extension = self
            .file
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase);
        let content_type = match extension.as_deref() {
            Some("pdf") => "application/pdf",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("eml") => "message/rfc822",
            Some("html" | "htm") => "text/html",
            _ => {
                return Err(anyhow!(
                    "save the confirmation as .pdf, .png, .jpg, .eml, or .html"
                ))
            }
        };
        let bytes = crate::files::read(&self.file)?;
        let filename = self
            .file
            .file_name()
            .and_then(|name| name.to_str())
            .context("the confirmation needs a UTF-8 file name")?;
        Ok(json!({
            "provider_reference": self.provider_reference, "filed_on": self.on,
            "filed_cents": self.filed_cents, "message_id": self.message_id,
            "filename": filename, "content_type": content_type,
            "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
        }))
    }
}

#[derive(Args)]
pub struct ClaimCorrection {
    #[command(flatten)]
    claim: ExistingClaim,
    /// Claim reference from the provider's corrected filing.
    #[arg(long)]
    provider_reference: String,
    /// Filed amount in cents, if confirmed.
    #[arg(long)]
    claimed_cents: Option<i32>,
}

#[derive(Args)]
pub struct ClaimAmountEvidence {
    #[command(flatten)]
    claim: ExistingClaim,
    /// Provider decision or remittance evidence identifier.
    #[arg(long)]
    reference: String,
    /// Confirmed amount in cents.
    #[arg(long)]
    cents: i32,
}

#[derive(Serialize, Copy, Clone, ValueEnum)]
#[serde(rename_all = "snake_case")]
enum ClaimService {
    AragAdviceOnly,
    AragRepresentation,
    LegalEaseLegalGuard,
    LegalEasePaymentAuthorization,
    Manual,
}

#[derive(Args)]
pub struct ClaimWork {
    /// Verified coverage and submission path for the completed service.
    #[arg(long, value_enum)]
    service: ClaimService,
    /// Verified provider benefit or benefit code.
    #[arg(long)]
    benefit: String,
    /// Service completion date (YYYY-MM-DD).
    #[arg(long)]
    performed_on: NaiveDate,
    /// Actual attorney minutes when matching Time Entries are unavailable.
    #[arg(long, conflicts_with = "time_entry")]
    attorney_minutes: Option<i32>,
    /// Existing Time Entry UUID. Repeat for multiple entries.
    #[arg(long)]
    time_entry: Vec<Uuid>,
    /// Stable label to distinguish multiple claims for the same benefit, service, and date.
    #[arg(long, default_value = "default")]
    work_key: String,
    #[command(flatten)]
    terms: ClaimTerms,
}

#[derive(Args)]
pub struct ClaimTerms {
    /// Identifier of the case-specific written approval or verified plan benefit.
    #[arg(long)]
    authorization_reference: Option<String>,
    /// Case-specific approved fixed fee in cents.
    #[arg(
        long,
        requires = "authorization_reference",
        conflicts_with = "rate_cents_per_hour"
    )]
    fixed_cents: Option<i32>,
    /// Approved hourly rate in cents.
    #[arg(long, requires_all = ["authorization_reference", "covered_minutes"])]
    rate_cents_per_hour: Option<i32>,
    /// Maximum authorized minutes for this work.
    #[arg(long, requires = "rate_cents_per_hour")]
    covered_minutes: Option<i32>,
    /// Additional minutes awaiting written authorization.
    #[arg(long, requires = "rate_cents_per_hour")]
    pending_minutes: Option<i32>,
}

impl ClaimTerms {
    fn evidence(&self) -> Result<Option<Value>> {
        match (&self.authorization_reference, self.fixed_cents, self.rate_cents_per_hour) {
            (Some(reference), Some(cents), None) =>
                Ok(Some(json!({"type": "fixed_fee", "reference": reference, "cents": cents}))),
            (Some(reference), None, Some(rate)) => Ok(Some(json!({
                "type": "capped_hours", "reference": reference, "rate_cents_per_hour": rate,
                "covered_minutes": self.covered_minutes, "pending_minutes": self.pending_minutes.unwrap_or_default()
            }))),
            (None, None, None) => Ok(None),
            _ => Err(anyhow!("supply a verified authorization reference and either a fixed fee or capped hourly terms")),
        }
    }
}

fn claim_key(value: &Value) -> Uuid {
    let digest = Sha256::digest(value.to_string());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn claim_event(claim: Uuid, on: NaiveDate, event: &Value) -> Value {
    let event_id = claim_key(&json!(["navigator-plan-claim-event", claim, on, event]));
    json!({"claim_id": claim, "event_id": event_id, "occurred_on": on, "event": event})
}

impl ExistingClaim {
    fn event(self, event: &Value) -> Value {
        claim_event(self.claim, self.on, event)
    }
}

impl ClaimSubmission {
    fn event(self) -> Value {
        let mut event = json!({"type": "submission", "claimed_cents": self.claimed_cents});
        if let Some(reference) = self.provider_reference {
            event["provider_reference"] = reference.into();
        }
        if let Some(message) = self.sent_message {
            event["sent_message_id"] = message.into();
        }
        self.claim.event(&event)
    }
}

impl ClaimCorrection {
    fn event(self) -> Value {
        self.claim.event(&json!({
            "type": "correction", "provider_reference": self.provider_reference, "claimed_cents": self.claimed_cents,
        }))
    }
}

impl ClaimAmountEvidence {
    fn event(self, kind: &str) -> Value {
        self.claim
            .event(&json!({"type": kind, "reference": self.reference, "cents": self.cents}))
    }
}

impl ClaimCmd {
    fn into_body(self, project: Uuid) -> Result<Option<Value>> {
        let body = match self {
            Self::Status
            | Self::Packet { .. }
            | Self::Review { .. }
            | Self::Receipt(_)
            | Self::MemberBirthDate
            | Self::ConsultationDraft { .. } => return Ok(None),
            Self::Work(work) => {
                let claim = claim_key(&json!([
                    "navigator-plan-claim",
                    project,
                    work.service,
                    work.benefit,
                    work.performed_on,
                    work.work_key,
                ]));
                let mut entries = work.time_entry;
                entries.sort_unstable();
                claim_event(
                    claim,
                    work.performed_on,
                    &json!({
                        "type": "work_recorded", "work": {
                            "service": work.service, "benefit": work.benefit, "performed_on": work.performed_on,
                            "attorney_minutes": work.attorney_minutes, "time_entry_ids": entries,
                            "authorization": work.terms.evidence()?,
                        }
                    }),
                )
            }
            Self::Authorize { claim, terms } => {
                let authorization = terms
                    .evidence()?
                    .ok_or_else(|| anyhow!("supply verified authorization terms"))?;
                claim.event(
                    &json!({"type": "authorization_confirmed", "authorization": authorization}),
                )
            }
            Self::Prepare {
                claim,
                interim_authorization,
            } => {
                let event = match interim_authorization {
                    Some(reference) => json!({
                        "type": "prepared_with_interim_authorization",
                        "authorization_reference": reference,
                    }),
                    None => json!({"type": "prepared"}),
                };
                claim.event(&event)
            }
            Self::Submit(submission) => submission.event(),
            Self::Group {
                claim,
                provider_reference,
                claimed_cents,
                allocation,
            } => {
                let count = allocation.len();
                let allocations = allocation
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>();
                anyhow::ensure!(allocations.len() == count, "enter each work entry once");
                claim.event(&json!({
                    "type": "group_submission",
                    "provider_reference": provider_reference,
                    "claimed_cents": claimed_cents,
                    "allocations": allocations,
                }))
            }
            Self::Reference {
                claim,
                provider_reference,
            } => claim.event(
                &json!({"type": "provider_reference", "provider_reference": provider_reference}),
            ),
            Self::Correct(correction) => correction.event(),
            Self::Approve(evidence) => evidence.event("approval"),
            Self::Deny { claim, reference } => {
                claim.event(&json!({"type": "denial", "reference": reference}))
            }
            Self::Pay(evidence) => evidence.event("payment"),
            Self::Reverse(evidence) => evidence.event("reversal"),
            Self::Record { input } => {
                let decoded = if input == Path::new("-") {
                    serde_json::from_reader(std::io::stdin().lock())
                } else {
                    let file = std::fs::File::open(input).context("open private claim event")?;
                    serde_json::from_reader(file)
                };
                decoded.map_err(|_| anyhow!("claim event must be valid JSON"))?
            }
        };
        Ok(Some(body))
    }
}

pub async fn claim(host: Option<&str>, project: Option<&str>, action: ClaimCmd) -> ExitCode {
    let result = async {
        let (route, token, id) = project_route(host, project).await?;
        claim_command(&route, &token, id, action).await
    }
    .await;
    finish("project legal-plan claim", result)
}

pub(crate) async fn claim_command(
    project_route: &str,
    token: &str,
    project: Uuid,
    action: ClaimCmd,
) -> Result<Value> {
    let route = format!("{project_route}/legal-plan-claims");
    let client = remote::authenticated_client_builder(project_route)?.build()?;
    if let ClaimCmd::Packet { claim, out } = &action {
        return packet(&client, &route, token, *claim, out).await;
    }
    if let ClaimCmd::Review {
        claim,
        citation,
        by_complaint,
    } = &action
    {
        let mut query = vec![("by_complaint", by_complaint.to_string())];
        query.extend(citation.clone().map(|number| ("citation", number)));
        return call(
            client
                .get(format!("{route}/{claim}/review"))
                .query(&query)
                .bearer_auth(token),
            "claim review",
        )
        .await;
    }
    if let ClaimCmd::Receipt(receipt) = &action {
        return call_within(
            client
                .post(format!("{route}/{}/receipt", receipt.claim))
                .bearer_auth(token)
                .json(&receipt.body()?),
            "claim receipt",
            Duration::from_secs(120),
        )
        .await;
    }
    if let ClaimCmd::ConsultationDraft {
        claim,
        form,
        request,
    } = &action
    {
        let result = call_within(
            client
                .post(format!("{route}/{claim}/drafts"))
                .bearer_auth(token)
                .json(&json!({"form_id":form,"request_id":request})),
            "consultation draft",
            Duration::from_secs(120),
        )
        .await?;
        return browser_link(result, "review", project_route);
    }
    if let ClaimCmd::MemberBirthDate = &action {
        let result = call(
            client
                .get(format!("{project_route}/claim-member-birth-date"))
                .bearer_auth(token),
            "claim member date status",
        )
        .await?;
        return browser_link(result, "form", project_route);
    }
    match action.into_body(project)? {
        None => call(client.get(route).bearer_auth(token), "claim status").await,
        Some(body) => {
            call(
                client.post(route).bearer_auth(token).json(&body),
                "claim record",
            )
            .await
        }
    }
}

fn browser_link(mut result: Value, key: &str, project_route: &str) -> Result<Value> {
    let path = result[key]
        .as_str()
        .context("claim response omitted the browser link")?;
    anyhow::ensure!(
        path.starts_with("/app/api/projects/"),
        "claim response returned an invalid browser path"
    );
    result[key] = reqwest::Url::parse(project_route)?
        .join(path)?
        .to_string()
        .into();
    Ok(result)
}

/// File the claim packet and write its PDF to `out`.
async fn packet(
    client: &reqwest::Client,
    route: &str,
    token: &str,
    claim: Uuid,
    out: &Path,
) -> Result<Value> {
    use base64::Engine as _;
    let mut filed = call_within(
        client
            .post(format!("{route}/{claim}/packet"))
            .bearer_auth(token),
        "claim packet",
        Duration::from_secs(120),
    )
    .await?;
    let pdf = filed
        .as_object_mut()
        .and_then(|filed| filed.remove("pdf_base64"))
        .and_then(|pdf| pdf.as_str().map(str::to_owned))
        .context("the site returned no packet PDF")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(pdf)
        .context("decode the packet PDF")?;
    crate::files::write(out, &bytes)?;
    filed["out"] = out.display().to_string().into();
    if filed["missing_proof"]
        .as_array()
        .is_some_and(|missing| !missing.is_empty())
    {
        eprintln!(
            "navigator: the plan asks for proof not filed on the Project: {}",
            filed["missing_proof"]
        );
    }
    Ok(filed)
}

#[cfg(test)]
mod tests {
    use super::{finish, firm_command, packet, LegalPlansCmd, PlanFields};
    use clap::Parser;
    use std::process::ExitCode;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn list_resolves_a_display_name_through_the_authorized_firm_directory() {
        /// `navigator legal-plans`'s own shape: `--firm` and the action.
        #[derive(Parser)]
        struct LegalPlans {
            #[arg(long)]
            firm: String,
            #[command(subcommand)]
            action: LegalPlansCmd,
        }
        let server = MockServer::start().await;
        let firm_id = uuid::Uuid::nil();
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .and(header("authorization", "Bearer token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": firm_id, "name": "Example Practice PC"}
            ])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm_id}/legal-plans")))
            .and(header("authorization", "Bearer token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .expect(1)
            .mount(&server)
            .await;

        let LegalPlans { firm, action } =
            LegalPlans::try_parse_from(["legal-plans", "--firm", "example practice pc", "list"])
                .unwrap();
        let plans = firm_command(&server.uri(), "token", &firm, action)
            .await
            .unwrap();
        assert_eq!(plans, serde_json::json!([]));
    }

    #[test]
    fn the_patch_carries_only_the_flags_given_and_keeps_an_empty_one_to_clear() {
        let fields = PlanFields {
            plan: Some("ARAG".into()),
            case_number: Some("4900000-001".into()),
            closed_on: Some(String::new()),
            ..PlanFields::default()
        };
        assert_eq!(
            serde_json::Value::Object(fields.patch().unwrap()),
            serde_json::json!({
                "legal_plan": "ARAG",
                "plan_case_number": "4900000-001",
                "plan_closed_on": "",
            })
        );
        assert!(PlanFields::default().patch().unwrap().is_empty());
    }

    #[test]
    fn verified_terms_use_the_benefit_shape_and_units() {
        let fields = PlanFields {
            plan: Some("LegalEASE".into()),
            benefit_code: Some("SAMPLE-BENEFIT".into()),
            cap_shape: Some(model::plan_benefit::PlanCapShape::HourlyCap),
            cap_minutes: Some(240),
            plan_rate_cents_per_hour: Some(9000),
            paralegal_rate_cents_per_hour: Some(4500),
            ..PlanFields::default()
        };
        let patch = fields.patch().unwrap();
        assert_eq!(patch["legal_plan"], "LegalEASE");
        assert_eq!(patch["benefit_code"], "SAMPLE-BENEFIT");
        let terms = &patch["benefit_terms"];
        assert_eq!(terms["cap_shape"], "hourly_cap");
        assert_eq!(terms["cap_minutes"], 240);
        assert_eq!(terms["plan_rate_cents_per_hour"], 9000);
        assert_eq!(terms["paralegal_rate_cents_per_hour"], 4500);
        let wrong_units = PlanFields {
            cap_cents: Some(5000),
            ..fields
        };
        assert!(wrong_units.patch().is_err());
    }

    #[tokio::test]
    async fn create_posts_the_plan_to_the_firm_and_a_refusal_names_its_action() {
        let server = MockServer::start().await;
        let firm = uuid::Uuid::nil();
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(ResponseTemplate::new(403))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{firm}/legal-plans")))
            .and(header("authorization", "Bearer token"))
            .and(body_json(serde_json::json!({
                "name": "Sample Panel Plan",
                "portal": "https://plan.example.com/account",
                "contact": null,
                "acceptance_sla_hours": 24,
                "turnaround_sla_days": 30,
                "reporting_requirements": null,
            })))
            .respond_with(
                ResponseTemplate::new(201)
                    .set_body_json(serde_json::json!({"name": "Sample Panel Plan"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/legal-plans")))
            .respond_with(ResponseTemplate::new(404).set_body_string("{}"))
            .mount(&server)
            .await;
        let created = firm_command(
            &server.uri(),
            "token",
            &firm.to_string(),
            LegalPlansCmd::Create {
                name: "Sample Panel Plan".into(),
                portal: Some("https://plan.example.com/account".into()),
                contact: None,
                acceptance_sla_hours: Some(24),
                turnaround_sla_days: Some(30),
                reporting_requirements: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(created["name"], "Sample Panel Plan");
        let refused = firm_command(
            &server.uri(),
            "token",
            &firm.to_string(),
            LegalPlansCmd::List,
        )
        .await
        .unwrap_err();
        assert!(refused.to_string().contains("legal plan list refused: 404"));
        let absent = LegalPlansCmd::Payments {
            action: super::payments::Action::Match {
                input: "/nonexistent/remittance.json".into(),
                write: false,
            },
        };
        let unread = firm_command(&server.uri(), "token", &firm.to_string(), absent).await;
        assert!(unread.unwrap_err().to_string().starts_with("read "));
        assert_eq!(finish("legal-plans", Err(refused)), ExitCode::FAILURE);
    }

    /// ENG-1436: the render POST carries an explicit zero length, so a strict
    /// ingress accepts it, and only a readable PDF reaches `out`.
    #[tokio::test]
    async fn the_packet_post_sends_a_length_and_writes_only_a_returned_pdf() {
        use base64::Engine as _;
        let server = MockServer::start().await;
        let claim = uuid::Uuid::nil();
        let route = format!("{}/claims", server.uri());
        Mock::given(method("POST"))
            .and(path(format!("/claims/{claim}/packet")))
            .and(header("content-length", "0"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "pdf_base64": base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7"),
                "missing_proof": [],
            })))
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("packet.pdf");
        let filed = packet(&reqwest::Client::new(), &route, "token", claim, &out)
            .await
            .expect("a strict ingress accepts the length-bearing POST");
        assert_eq!(std::fs::read(&out).unwrap(), b"%PDF-1.7");
        assert!(filed.get("pdf_base64").is_none(), "the PDF is not echoed");

        let refused = dir.path().join("refused.pdf");
        server.reset().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(411))
            .mount(&server)
            .await;
        assert!(
            packet(&reqwest::Client::new(), &route, "token", claim, &refused)
                .await
                .is_err()
        );
        assert!(!refused.exists(), "a refused render writes no file");
    }
}

#[cfg(test)]
mod collections_tests {
    use super::*;
    use clap::Parser;
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[derive(Parser)]
    struct ClaimCli {
        #[command(subcommand)]
        action: ClaimCmd,
    }

    pub(super) fn parse(args: &[&str]) -> ClaimCmd {
        ClaimCli::try_parse_from(std::iter::once("claim").chain(args.iter().copied()))
            .unwrap()
            .action
    }

    #[tokio::test]
    async fn protected_claim_commands_return_browser_links_and_keep_the_request_identity() {
        let server = MockServer::start().await;
        let project = Uuid::new_v4();
        let claim = Uuid::new_v4();
        let form_id = Uuid::new_v4();
        let request_id = Uuid::new_v4();
        let project_path = format!("/app/api/projects/{project}");
        let origin = server.uri();
        let route = format!("{origin}{project_path}");
        let form = format!("{project_path}/claim-member-birth-date/form");
        let draft = format!("{project_path}/legal-plan-claims/{claim}/drafts");
        let review = format!("{draft}/{}", Uuid::new_v4());
        Mock::given(method("GET"))
            .and(path(format!("{project_path}/claim-member-birth-date")))
            .and(header("authorization", "Bearer token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"present": true, "form": form})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&draft))
            .and(header("authorization", "Bearer token"))
            .and(body_json(
                json!({"form_id": form_id, "request_id": request_id}),
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"review": review, "missing_fields": ["date_of_birth"]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            claim_command(&route, "token", project, parse(&["member-birth-date"]))
                .await
                .unwrap(),
            json!({"present": true, "form": format!("{origin}{form}")}),
        );
        let result = claim_command(
            &route,
            "token",
            project,
            parse(&[
                "consultation-draft",
                "--claim",
                &claim.to_string(),
                "--form",
                &form_id.to_string(),
                "--request",
                &request_id.to_string(),
            ]),
        )
        .await
        .unwrap();
        assert_eq!(
            result,
            json!({"review": format!("{origin}{review}"), "missing_fields": ["date_of_birth"]})
        );
        assert!(browser_link(json!({}), "form", &route).is_err());
        assert!(browser_link(
            json!({"form": "https://external.example/form"}),
            "form",
            &route
        )
        .is_err());
    }

    #[tokio::test]
    async fn economics_report_preserves_evidence_and_distinguishes_zero_from_unrecorded() {
        let server = MockServer::start().await;
        let firm = Uuid::new_v4();
        let report = json!({
            "from": "2025-12-07", "through": "2026-12-06",
            "activity": [{"practice": "Estate planning", "source": "Direct", "opened": 2, "closed": 0}],
            "revenue": [{"practice": "Estate planning", "source": "Direct", "recorded_as": "Invoice", "currency": "USD", "billed_cents": 12550, "collected_cents": 0}],
            "plan_work": [{"matter_type": "Consultation", "minutes": 60, "plan_collections_cents": 5100, "cents_per_hour": 5100}],
            "evidence": ["Allocated cost unavailable."]
        });
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/practice-economics")))
            .and(header("authorization", "Bearer token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&report))
            .expect(1)
            .mount(&server)
            .await;
        let result = firm_command(
            &server.uri(),
            "token",
            &firm.to_string(),
            LegalPlansCmd::PracticeEconomics { json: true },
        )
        .await
        .unwrap();
        assert_eq!(result, report);
        let text = render_practice_economics(&result);
        for value in [
            "2025-12-07 through 2026-12-06",
            "Estate planning",
            "$125.50",
            "$0.00",
            "Consultation",
            "$51.00",
            "Unrecorded",
            "Allocated cost unavailable.",
        ] {
            assert!(text.contains(value), "{value} missing from {text}");
        }
    }

    #[test]
    fn navigator_project_registers_the_documented_work_command() {
        use crate::commands::Cli;
        assert!(Cli::try_parse_from([
            "navigator",
            "project",
            "legal-plan",
            "claim",
            "--project",
            "synthetic-matter",
            "work",
            "--service",
            "arag-advice-only",
            "--benefit",
            "SAMPLE",
            "--performed-on",
            "2026-11-01",
            "--attorney-minutes",
            "30",
        ])
        .is_ok());
    }

    #[tokio::test]
    async fn a_claim_receipt_posts_the_confirmation_and_refused_claim_doors_name_their_action() {
        let server = MockServer::start().await;
        let project = Uuid::new_v4();
        let claim = Uuid::new_v4().to_string();
        let project_path = format!("/app/api/projects/{project}");
        let route = format!("{}{project_path}", server.uri());
        Mock::given(method("POST"))
            .and(path(format!(
                "{project_path}/legal-plan-claims/{claim}/receipt"
            )))
            .and(header("authorization", "Bearer token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"submitted": true})))
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let confirmation = dir.path().join("confirmation.pdf");
        std::fs::write(&confirmation, b"%PDF-1.4 synthetic confirmation").unwrap();
        let receipt = [
            "receipt",
            "--claim",
            &claim,
            "--on",
            "2026-11-03",
            "--provider-reference",
            "synthetic-reference",
            "--file",
            confirmation.to_str().unwrap(),
        ];
        assert_eq!(
            claim_command(&route, "token", project, parse(&receipt))
                .await
                .unwrap(),
            json!({"submitted": true})
        );
        Mock::given(method("POST"))
            .and(path(format!(
                "{project_path}/legal-plan-claims/{claim}/packet"
            )))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"pdf_base64": "JVBERg=="})),
            )
            .mount(&server)
            .await;
        // Every other door answers 404, so each refusal names its own action.
        let form = Uuid::new_v4().to_string();
        let request = Uuid::new_v4().to_string();
        let out = dir.path().join("missing").join("packet.pdf");
        for (args, expected) in [
            (
                vec!["member-birth-date"],
                "claim member date status refused",
            ),
            (
                vec![
                    "consultation-draft",
                    "--claim",
                    &claim,
                    "--form",
                    &form,
                    "--request",
                    &request,
                ],
                "consultation draft refused",
            ),
            (
                vec!["packet", "--claim", &claim, "--out", out.to_str().unwrap()],
                "write ",
            ),
        ] {
            let error = claim_command(&route, "token", project, parse(&args))
                .await
                .unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
        assert!(!out.exists());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One CLI walk exercises the documented actions.
    async fn claim_cli_sends_typed_work_through_payment_and_loads_the_worklist() {
        let server = MockServer::start().await;
        let firm = Uuid::now_v7();
        let project = Uuid::now_v7();
        let project_path = format!("/app/api/projects/{project}");
        let route = format!("{}{project_path}", server.uri());
        let work = [
            "work",
            "--service",
            "legal-ease-payment-authorization",
            "--benefit",
            "SAMPLE",
            "--performed-on",
            "2026-11-01",
            "--attorney-minutes",
            "90",
            "--authorization-reference",
            "sample-authorization",
            "--rate-cents-per-hour",
            "12000",
            "--covered-minutes",
            "60",
            "--pending-minutes",
            "30",
        ];
        let initial = parse(&work).into_body(project).unwrap().unwrap();
        assert_eq!(initial, parse(&work).into_body(project).unwrap().unwrap());
        assert_eq!(
            initial["event"]["work"]["authorization"],
            json!({
                "type": "capped_hours", "reference": "sample-authorization", "rate_cents_per_hour": 12000,
                "covered_minutes": 60, "pending_minutes": 30,
            })
        );
        let claim_id = initial["claim_id"].as_str().unwrap();
        let prepare = ["prepare", "--claim", claim_id, "--on", "2026-11-01"];
        let submit = [
            "submit",
            "--claim",
            claim_id,
            "--on",
            "2026-11-01",
            "--provider-reference",
            "sample-confirmation",
            "--claimed-cents",
            "12000",
        ];
        let pay = [
            "pay",
            "--claim",
            claim_id,
            "--on",
            "2026-11-09",
            "--reference",
            "sample-payment",
            "--cents",
            "7000",
        ];
        for (args, expected) in [
            (&work[..], initial.clone()),
            (
                &prepare[..],
                parse(&prepare).into_body(project).unwrap().unwrap(),
            ),
            (
                &submit[..],
                parse(&submit).into_body(project).unwrap().unwrap(),
            ),
            (&pay[..], parse(&pay).into_body(project).unwrap().unwrap()),
        ] {
            Mock::given(method("POST"))
                .and(path(format!("{project_path}/legal-plan-claims")))
                .and(header("authorization", "Bearer token"))
                .and(body_json(&expected))
                .respond_with(ResponseTemplate::new(200).set_body_json(&expected))
                .expect(1)
                .mount(&server)
                .await;
            let response = claim_command(&route, "token", project, parse(args))
                .await
                .unwrap();
            assert_eq!(response, expected);
        }
        let report = json!({"plans": {"Legal Ease": {"net_collected_cents": 7000}}});
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/firms/{firm}/legal-plan-collections"
            )))
            .and(query_param("totals_only", "false"))
            .and(header("authorization", "Bearer token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&report))
            .expect(1)
            .mount(&server)
            .await;
        let result = firm_command(
            &server.uri(),
            "token",
            &firm.to_string(),
            LegalPlansCmd::Collections {
                totals_only: false,
                filing_review: false,
                counts_only: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(result, report);
    }

    #[test]
    fn an_interim_authorization_prepares_a_claim_before_its_milestone() {
        let claim = Uuid::nil().to_string();
        let body = parse(&[
            "prepare",
            "--claim",
            &claim,
            "--on",
            "2026-11-02",
            "--interim-authorization",
            "sample-interim",
        ])
        .into_body(Uuid::nil())
        .unwrap()
        .unwrap();
        assert_eq!(
            body["event"],
            json!({"type": "prepared_with_interim_authorization", "authorization_reference": "sample-interim"})
        );
    }
}

#[cfg(test)]
mod private_configuration_tests {
    use super::*;

    #[test]
    fn private_plan_configuration_rejects_case_data_without_echoing_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legal-plan.yaml");
        std::fs::write(
            &path,
            "name: Example Plan\nfiling_rules: []\ncase_number: SYNTHETIC_MARKER\n",
        )
        .unwrap();
        let error = read_configuration(&path).unwrap_err();
        assert!(!format!("{error:#}").contains("SYNTHETIC_MARKER"));
    }

    fn receipt(file: std::path::PathBuf) -> ClaimReceipt {
        ClaimReceipt {
            claim: Uuid::nil(),
            on: NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(),
            provider_reference: "SYNTH-1".into(),
            filed_cents: Some(4200),
            message_id: None,
            file,
        }
    }

    #[test]
    fn a_claim_receipt_body_names_each_confirmation_type_and_refuses_others() {
        let dir = tempfile::tempdir().unwrap();
        for (name, content_type) in [
            ("proof.pdf", "application/pdf"),
            ("proof.PNG", "image/png"),
            ("proof.jpeg", "image/jpeg"),
            ("proof.eml", "message/rfc822"),
            ("proof.htm", "text/html"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"abc").unwrap();
            let body = receipt(path).body().unwrap();
            assert_eq!(body["content_type"], content_type);
            assert_eq!(body["filename"], name);
            assert_eq!(body["content_base64"], "YWJj");
            assert_eq!(body["filed_on"], "2026-01-02");
            assert_eq!(body["filed_cents"], 4200);
        }
        let refused = receipt(dir.path().join("proof.txt")).body().unwrap_err();
        assert!(refused.to_string().contains(".pdf, .png"));
        let missing = receipt(dir.path().join("absent.pdf")).body().unwrap_err();
        assert!(missing.to_string().starts_with("read "));
    }

    #[test]
    fn filing_review_can_omit_amounts_including_for_configured_plans() {
        let report = json!({"filing_review": {
            "ARAG": {"eligible_unsubmitted_count": 0, "eligible_unsubmitted_cents": 0},
            "LegalEASE": {"eligible_unsubmitted_count": 0, "eligible_unsubmitted_cents": 0},
            "Example Plan": {"eligible_unsubmitted_count": 1, "eligible_unsubmitted_cents": 100}
        }});
        let text = render_filing_review(&report, true).unwrap();
        assert!(text.contains("Example Plan"));
        assert!(!text.contains('$'));
        assert!(!text.contains("Verified amount"));
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use crate::projects::test_login::signed_in;
    use std::process::ExitCode;
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn the_firm_verbs_run_through_the_stored_login_and_render_their_tables() {
        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let firm = Uuid::now_v7();
        let collections = format!("/app/api/firms/{firm}/legal-plan-collections");
        Mock::given(method("GET"))
            .and(path(&collections))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"filing_review": {
                    "ARAG": {"eligible_unsubmitted_count": 2, "eligible_unsubmitted_cents": 15000},
                    "LegalEASE": {"eligible_unsubmitted_count": 0, "eligible_unsubmitted_cents": 0}
                }})),
            )
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/practice-economics")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "from": "2025-12-07", "through": "2026-12-06",
                "activity": [], "revenue": [], "plan_work": [], "evidence": []
            })))
            .expect(1)
            .mount(&server)
            .await;
        let host = Some(server.uri());
        let firm = firm.to_string();
        for action in [
            LegalPlansCmd::Collections {
                totals_only: true,
                filing_review: true,
                counts_only: false,
            },
            LegalPlansCmd::Collections {
                totals_only: false,
                filing_review: false,
                counts_only: false,
            },
            LegalPlansCmd::PracticeEconomics { json: false },
        ] {
            assert_eq!(
                run(firm.clone(), host.clone(), action).await,
                ExitCode::SUCCESS
            );
        }
        let review = render_filing_review(
            &json!({"filing_review": {
                "ARAG": {"eligible_unsubmitted_count": 2, "eligible_unsubmitted_cents": 15000},
                "LegalEASE": {"eligible_unsubmitted_count": 0, "eligible_unsubmitted_cents": 0}
            }}),
            false,
        )
        .unwrap();
        assert!(review.contains("Verified amount"), "{review}");
        assert!(review.contains("$150.00"), "{review}");
        assert!(render_filing_review(&json!({}), false).is_err());
    }

    #[tokio::test]
    async fn billable_lists_every_plan_matter_with_confirmed_totals_and_unknown_amounts() {
        use crate::commands::Cli;
        use clap::Parser as _;

        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let firm = Uuid::now_v7();
        let row = |project: &str, plan: Value, member: Value, expenses: i64, status: &str| {
            json!({
                "project": project, "plan_case_number": format!("case-{project}"),
                "attorney_minutes": 690, "paralegal_minutes": 30, "plan_cents": plan,
                "member_cents": member, "expenses_cents": expenses, "claimed_cents": 0,
                "status": status, "missing_terms": if plan.is_null() { json!(["cap", "plan rate"]) } else { json!([]) },
            })
        };
        let report = json!({"plans": {"Synthetic Plan": {
            "ready_to_claim_cents": 100_000, "accruing_cents": 7_000, "member_cents": 30_000,
            "expenses_cents": 2_000, "unconfirmed_matters": 1,
            "matters": [
                row("matter-a", json!(70_000), json!(30_000), 2_000, "ready_to_claim"),
                row("matter-d", Value::Null, Value::Null, 0, "missing_terms"),
                {"project": "matter-e"},
            ],
        }}});
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/legal-plan-billable")))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&report))
            .expect(3)
            .mount(&server)
            .await;
        for (json, missing_terms) in [(false, false), (true, false), (false, true)] {
            let mut args = vec!["navigator", "legal-plans"];
            args.extend(["--firm", "synthetic", "billable"]);
            args.extend(json.then_some("--json"));
            args.extend(missing_terms.then_some("--missing-terms"));
            assert!(Cli::try_parse_from(args).is_ok());
            assert_eq!(
                run(
                    firm.to_string(),
                    Some(server.uri()),
                    LegalPlansCmd::Billable {
                        json,
                        missing_terms
                    }
                )
                .await,
                ExitCode::SUCCESS
            );
        }
        let text = render_billable(&report);
        let cells = |name: &str| -> Vec<String> {
            let line = text.lines().find(|line| line.contains(name)).unwrap();
            line.split('|')
                .map(|cell| cell.trim().to_owned())
                .filter(|cell| !cell.is_empty())
                .collect()
        };
        assert_eq!(
            cells("matter-a"),
            [
                "matter-a",
                "case-matter-a",
                "12:00",
                "$700.00",
                "$300.00",
                "$20.00",
                "ready to claim"
            ]
        );
        assert_eq!(
            cells("matter-d"),
            [
                "matter-d",
                "case-matter-d",
                "12:00",
                "unknown",
                "unknown",
                "$0.00",
                "missing terms",
                "cap, plan rate"
            ]
        );
        assert_eq!(
            cells("matter-e"),
            ["matter-e", "unknown", "unknown", "unknown", "unknown", "unknown"]
        );
        assert!(text.starts_with("Synthetic Plan\n"), "{text}");
        assert!(
            text.contains(
                "Confirmed totals: $1000.00 ready to claim, $70.00 accruing, $300.00 member, $20.00 \
                 expenses. Matters with an unknown plan amount, left out of the totals: 1."
            ),
            "{text}"
        );
        assert_eq!(
            render_billable(&json!({"plans": {}})),
            "The Firm has no plan matters you can see."
        );
    }

    #[test]
    fn missing_terms_review_keeps_plan_totals_and_only_lists_matters_with_incomplete_terms() {
        let value = filter_missing_terms(json!({"plans": {"Sample Plan": {
            "ready_to_claim_cents": 1000,
            "unconfirmed_matters": 2,
            "matters": [
                {"status": "ready_to_claim"},
                {"status": "missing_terms", "missing_terms": ["cap"]},
                {"status": "unknown"}
            ]
        }}}));
        assert_eq!(value["plans"]["Sample Plan"]["ready_to_claim_cents"], 1000);
        assert_eq!(value["plans"]["Sample Plan"]["unconfirmed_matters"], 2);
        assert_eq!(
            value["plans"]["Sample Plan"]["matters"],
            json!([
                {"status": "missing_terms", "missing_terms": ["cap"]}
            ])
        );
        let totals = filter_missing_terms(json!({"plans": {"Totals Only": {"matters": null}}}));
        assert_eq!(totals, json!({"plans": {"Totals Only": {"matters": null}}}));
    }

    #[test]
    fn grouped_filing_command_carries_a_single_reference_with_itemized_allocations() {
        let primary = Uuid::from_u128(1);
        let member = Uuid::from_u128(2);
        let first = format!("{primary}=1000");
        let second = format!("{member}=2000");
        let change = |second: &str| {
            super::collections_tests::parse(&[
                "group",
                "--claim",
                &primary.to_string(),
                "--on",
                "2026-11-02",
                "--provider-reference",
                "SAMPLE-GROUP",
                "--claimed-cents",
                "3000",
                "--allocation",
                &first,
                "--allocation",
                second,
            ])
            .into_body(Uuid::nil())
        };
        let body = change(&second).unwrap().unwrap();
        assert_eq!(body["claim_id"], primary.to_string());
        assert_eq!(body["event"]["allocations"][primary.to_string()], 1000);
        assert_eq!(body["event"]["allocations"][member.to_string()], 2000);
        assert_eq!(body["event"]["provider_reference"], "SAMPLE-GROUP");
        assert!(change(&first).is_err());
        assert!(parse_claim_allocation("missing separator").is_err());
        assert!(parse_claim_allocation("not-a-uuid=10").is_err());
        assert!(parse_claim_allocation(&format!("{primary}=0")).is_err());
    }

    #[tokio::test]
    async fn configure_validates_or_saves_and_claim_filing_targets_the_named_plan() {
        let server = MockServer::start().await;
        let firm = Uuid::now_v7();
        let plan = Uuid::now_v7();
        let route = format!("/app/api/firms/{firm}/legal-plans");
        Mock::given(method("PUT"))
            .and(path(format!("{route}/configuration")))
            .and(query_param("dry_run", "true"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("{route}/configuration")))
            .and(query_param("dry_run", "false"))
            .respond_with(ResponseTemplate::new(422))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": plan, "name": "Example Plan"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("{route}/{plan}/claim-filing")))
            .and(body_json(json!({
                "file_with": "claims@example.test", "subject": null, "invoice_to": null,
                "form_title": null, "proof": ["engagement_letter", "filed_document"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"saved": true})))
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plan.yaml");
        std::fs::write(&file, "name: Example Plan\nfiling_rules: []\n").unwrap();
        let base = server.uri();
        let firm = firm.to_string();
        let validated = firm_command(
            &base,
            "token",
            &firm,
            LegalPlansCmd::Configure {
                file: file.clone(),
                dry_run: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(validated, json!({"configuration": "validated"}));
        let refused = firm_command(
            &base,
            "token",
            &firm,
            LegalPlansCmd::Configure {
                file,
                dry_run: false,
            },
        )
        .await
        .unwrap_err();
        assert!(refused.to_string().contains("422"), "{refused}");
        let filing = |plan: &str| LegalPlansCmd::ClaimFiling {
            plan: plan.into(),
            file_with: "claims@example.test".into(),
            subject: None,
            invoice_to: None,
            form_title: None,
            proof: vec![ClaimProof::EngagementLetter, ClaimProof::FiledDocument],
        };
        assert_eq!(
            firm_command(&base, "token", &firm, filing(" example plan "))
                .await
                .unwrap(),
            json!({"saved": true})
        );
        for asset in [Some("brand/plans/example.svg"), None] {
            Mock::given(method("PUT"))
                .and(path(format!("{route}/{plan}/logo")))
                .and(body_json(json!({ "logo_object_key": asset })))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"logo": asset})))
                .expect(1)
                .mount(&server)
                .await;
            let logo = LegalPlansCmd::Logo {
                plan: "example plan".into(),
                asset: asset.map(str::to_owned),
                clear: asset.is_none(),
            };
            assert_eq!(
                firm_command(&base, "token", &firm, logo).await.unwrap(),
                json!({"logo": asset})
            );
        }
        let missing = firm_command(&base, "token", &firm, filing("Other Plan"))
            .await
            .unwrap_err();
        assert!(missing.to_string().contains("no plan named Other Plan"));
    }

    #[tokio::test]
    async fn portal_status_and_claim_forms_resolve_the_named_plan_through_the_firm() {
        let server = MockServer::start().await;
        let firm = Uuid::now_v7();
        let plan = Uuid::now_v7();
        let route = format!("/app/api/firms/{firm}/legal-plans");
        Mock::given(method("GET"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": plan, "name": "Example Plan", "portal": "https://plan.example.test"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{route}/{plan}/claim-forms")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"versions": []})))
            .expect(1)
            .mount(&server)
            .await;
        let (base, firm) = (server.uri(), firm.to_string());
        let portal = |plan: &str| LegalPlansCmd::Portal {
            plan: plan.into(),
            action: portal::Action::Status,
        };
        assert_eq!(
            firm_command(&base, "token", &firm, portal("example plan"))
                .await
                .unwrap(),
            json!({"plan": "Example Plan", "enrolled": false})
        );
        assert!(firm_command(&base, "token", &firm, portal("Other Plan"))
            .await
            .unwrap_err()
            .to_string()
            .contains("no plan named Other Plan"));
        assert_eq!(
            firm_command(
                &base,
                "token",
                &firm,
                LegalPlansCmd::ClaimForms {
                    plan,
                    action: claim_forms::Action::List,
                },
            )
            .await
            .unwrap(),
            json!({"versions": []})
        );
    }

    #[tokio::test]
    async fn project_plan_verbs_read_patch_and_record_claims_through_the_login() {
        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let project = Uuid::now_v7();
        let claim_id = Uuid::now_v7();
        let project_path = format!("/app/api/projects/{project}");
        Mock::given(method("GET"))
            .and(path(format!("{project_path}/legal-plan")))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"legal_plan": null})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("{project_path}/legal-plan")))
            .and(body_json(json!({"plan_case_number": "SAMPLE-1"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"code": "sample"})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{project_path}/legal-plan-claims")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"claims": []})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "{project_path}/legal-plan-claims/{claim_id}/review"
            )))
            .and(query_param("by_complaint", "false"))
            .and(query_param("citation", "C-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"review": []})))
            .expect(1)
            .mount(&server)
            .await;
        let host = server.uri();
        let project_id = project.to_string();
        let (host, project_ref) = (Some(host.as_str()), Some(project_id.as_str()));
        assert_eq!(show(host, project_ref).await, ExitCode::SUCCESS);
        let fields = PlanFields {
            case_number: Some("SAMPLE-1".into()),
            ..PlanFields::default()
        };
        assert_eq!(set(host, project_ref, &fields).await, ExitCode::SUCCESS);
        // An empty patch is refused before any request.
        assert_eq!(
            set(host, project_ref, &PlanFields::default()).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            claim(host, project_ref, ClaimCmd::Status).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            claim(
                host,
                project_ref,
                ClaimCmd::Review {
                    claim: claim_id,
                    citation: Some("C-1".into()),
                    by_complaint: false,
                },
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    /// Run from its own checkout, a matter's plan change also writes the
    /// plan's name to `navigator.yaml`, and clearing the plan removes it.
    #[tokio::test]
    async fn a_checkout_records_the_plan_the_site_returned() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_checkout_records_the_plan_the_site_returned"
        )) {
            return;
        }
        let id = Uuid::now_v7();
        let (server, _login) =
            crate::projects::test_login::site(json!([{"id": id, "code": "sample-matter"}])).await;
        let route = format!("/app/api/projects/{id}/legal-plan");
        for (sent, plan) in [
            ("ARAG", json!({"name": "ARAG"})),
            ("", json!(null)),
            ("Other", json!({})),
        ] {
            Mock::given(method("PATCH"))
                .and(path(&route))
                .and(body_json(json!({"legal_plan": sent})))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"code": "sample-matter", "legal_plan": plan})),
                )
                .expect(1)
                .mount(&server)
                .await;
        }
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("navigator.yaml");
        let host = "navigator.example.com";
        let store = crate::credentials::served_by_path().unwrap();
        let mut session = crate::credentials::load(&store).unwrap();
        let origin = crate::credentials::ServedBy {
            base: server.uri(),
            checked_at: chrono::Utc::now().timestamp(),
        };
        session.served_by.insert(format!("https://{host}"), origin);
        crate::credentials::save(&store, &session).unwrap();
        let handles = "  lawyer_dri: lawyer@example.com\n  client_dri: client@example.com\n  \
                       private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n";
        let text = format!("project:\n  name: sample-matter\n  host: {host}\n{handles}");
        std::fs::write(&manifest, text).unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let set = |plan: &str| {
            let fields = PlanFields {
                plan: Some(plan.into()),
                ..PlanFields::default()
            };
            async move { super::set(None, None, &fields).await }
        };
        let written = || std::fs::read_to_string(&manifest).unwrap();
        assert_eq!(set("ARAG").await, ExitCode::SUCCESS);
        assert!(written().contains("legal_plan: ARAG"), "{}", written());
        assert_eq!(set("").await, ExitCode::SUCCESS);
        assert!(!written().contains("legal_plan"));
        assert_ne!(
            set("Other").await,
            ExitCode::SUCCESS,
            "no plan name came back"
        );
        assert!(!written().contains("legal_plan"));
    }

    #[tokio::test]
    async fn a_lost_plan_request_names_its_action() {
        let request = reqwest::Client::new().get("http://127.0.0.1:1/plan");
        let error = super::call(request, "show").await.unwrap_err();
        assert_eq!(error.to_string(), "show legal plan");
    }
}
