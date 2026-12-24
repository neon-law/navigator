//! The Billing tab's rows: a matter's time entries, invoices, expenses, and
//! fee structures, plus the matter header's running-timer widget.
//!
//! The dashboard's read seam for the time-tracking and billing stores
//! (`store::time_entries`, `store::timers`, `store::attorney_rates`,
//! `store::matter_invoices`, `store::project_costs`), beside the write doors in
//! the portal's time-tracking JSON API and the tab's native form handlers.
//! Reached only through `store::access::matter_viewer` — a participation row
//! is required of every tier (ENG-81), and Billing is a firm-side surface, so
//! a client-side participant, a clerk, an unassigned lawyer, Owner and Admin
//! included, all get the non-disclosing `404`.
//!
//! Rows are plain scalars — no `store` type crosses to the wasm build — and
//! money renders server-formatted from integer cents, never floats. The
//! invoice list reads the Matter Invoice ledger.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{
    Badge, BadgeTone, Empty, Field, FormCard, Heading, PaidInto, PaidIntoChip, PaidIntoPath,
};
use crate::portal_project_detail::TrustView;

/// The plan, this matter's verified terms, and the plan's fees in effect today. The fee schedule is
/// narrowed to the matter's Plan Matter Type and onboarding state when the Project records them.
#[cfg(feature = "server")]
async fn legal_plan_view(
    pg: &store::postgres::PostgresDb,
    firm: uuid::Uuid,
    plan: uuid::Uuid,
    project: &store::projects::Project,
) -> Result<LegalPlanView, store::legal_plans::LegalPlanError> {
    use store::legal_plans;
    let name = legal_plans::find(pg, firm, plan)
        .await?
        .map_or_else(|| "Legal Plan".to_owned(), |plan| plan.name);
    let label = match &project.plan_case_number {
        Some(case) => format!("{name} · case {case}"),
        None => name,
    };
    let mut rates: Vec<String> = legal_plans::project_benefit_terms(pg, firm, project.id)
        .await?
        .map(|terms| terms_line(&terms))
        .into_iter()
        .collect();
    let today = chrono::Utc::now().date_naive();
    for fee in legal_plans::current_fees(pg, firm, plan, today).await? {
        let matter_type = fee.matter_type.as_str();
        if project
            .plan_matter_type
            .as_deref()
            .is_some_and(|wanted| wanted != matter_type)
            || project
                .onboarding_jurisdiction
                .as_deref()
                .is_some_and(|state| !state.eq_ignore_ascii_case(&fee.state))
        {
            continue;
        }
        rates.push(fee_line(
            &fee.covered_benefit,
            matter_type,
            &fee.state,
            fee.plan_fee_cents,
            fee.supplemental_hourly_cents,
            fee.supplemental_flat_cents,
            &fee.effective_on.to_string(),
        ));
    }
    Ok(LegalPlanView { label, rates })
}

#[cfg(feature = "server")]
pub(crate) async fn read_claims(
    application_store: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    project: &store::projects::Project,
    viewer: store::access::MatterViewer,
    role: store::persons::Role,
    person: Option<uuid::Uuid>,
) -> Result<(Option<LegalPlanView>, Vec<PlanClaimRow>), ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use crate::portal_project_detail::format_usd;
    use store::firm_capability::FirmCapability;

    let Some(firm) = project.firm_id.filter(|_| viewer.is_firm_side()) else {
        return Ok((None, Vec::new()));
    };
    if !FirmCapability::ViewDirectory
        .resolve(application_store, role, person, firm)
        .await
        .map_err(server_error)?
        .is_allowed()
    {
        return Ok((None, Vec::new()));
    }
    let legal_plan = match project.legal_plan_id {
        Some(plan) => Some(
            legal_plan_view(pg, firm, plan, project)
                .await
                .map_err(server_error)?,
        ),
        None => None,
    };
    let mut connection = pg.pool().acquire().await.map_err(server_error)?;
    Ok((
        legal_plan,
        store::plan_claims::for_matter_billing(&mut connection, project, firm)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|claim| {
                let billing = claim.billing;
                let status = billing.filing_label().map_or_else(
                    || crate::sections::instruments::words(&billing.status),
                    str::to_owned,
                );
                PlanClaimRow {
                    id: billing.id,
                    plan: claim.plan_name,
                    case_number: claim.plan_case_number,
                    benefit: billing.benefit,
                    service_date: billing.performed_on.to_string(),
                    minutes: claim.attorney_minutes,
                    covered_minutes: claim.covered_minutes,
                    annotation_price: claim.annotation_rate.map(|rate| {
                        if rate == 0 {
                            "Verified fixed fee".to_owned()
                        } else {
                            format!("{} per hour", format_usd(i64::from(rate)))
                        }
                    }),
                    status,
                    projected: billing.projected_fee_cents.map(format_usd),
                    filed: billing
                        .filed_cents
                        .map(|cents| format_usd(i64::from(cents))),
                    outstanding: billing.approved_outstanding_cents.map(format_usd),
                    received: format_usd(billing.net_cash_received_cents),
                    time_entry_ids: claim.time_entry_ids,
                }
            })
            .collect(),
    ))
}

/// One time entry on the matter, for the tab's table.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TimeEntryRow {
    pub id: String,
    /// The attorney's display name, resolved from the person directory.
    pub attorney: String,
    /// ISO `yyyy-mm-dd` — the date the work was performed.
    pub performed_on: String,
    /// Whole minutes of work, 1..=1440.
    pub minutes: i32,
    pub description: String,
    pub activity: Option<String>,
    #[serde(default)]
    pub editable: bool,
    pub billable: bool,
    /// The entry's priced amount, server-formatted from the snapshotted rate
    /// and minutes. Non-billable work renders unpriced (a dash), never $0.
    pub amount: Option<String>,
    /// The stored word: `timer` or `manual` (`store::time_entries::
    /// TimeEntrySource::as_str`) — where the row came from.
    pub source: String,
    /// The stored word: `unbilled`, `reserved`, `invoiced`, or `written_off`
    /// (`store::time_entries::BillingStatus::as_str`).
    pub billing_status: String,
}

/// The matter's Legal Plan as the lawyer's Fee structure shows it: the plan and case number, then
/// the verified terms for this matter and the plan's current fee schedule, one line each. Firm-side
/// only; a client view never receives it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegalPlanView {
    pub label: String,
    pub rates: Vec<String>,
}

#[cfg(any(feature = "server", test))]
fn terms_line(terms: &store::legal_plans::PlanBenefitTerms) -> String {
    use crate::portal_project_detail::format_usd;
    let money = |cents: Option<i32>| cents.map(|cents| format_usd(i64::from(cents)));
    let mut parts = vec![terms.cap_shape.as_str().replace('_', " ")];
    parts.extend(
        terms
            .cap_minutes
            .map(|minutes| format!("cap {minutes} min")),
    );
    parts.extend(money(terms.cap_cents).map(|cap| format!("cap {cap}")));
    parts.extend(money(terms.contested_cap_cents).map(|cap| format!("contested cap {cap}")));
    parts.extend(money(terms.plan_rate_cents_per_hour).map(|rate| format!("plan rate {rate}/hr")));
    parts.extend(
        money(terms.paralegal_rate_cents_per_hour).map(|rate| format!("paralegal {rate}/hr")),
    );
    parts.extend(
        money(terms.member_rate_cents_per_hour).map(|rate| format!("member pays {rate}/hr")),
    );
    format!("Verified for this matter: {}", parts.join(" · "))
}

#[cfg(any(feature = "server", test))]
fn fee_line(
    benefit: &str,
    matter_type: &str,
    state: &str,
    plan_fee_cents: i32,
    hourly_cents: Option<i32>,
    flat_cents: Option<i32>,
    since: &str,
) -> String {
    use crate::portal_project_detail::format_usd;
    let money = |cents: i32| format_usd(i64::from(cents));
    let mut parts = vec![format!(
        "{benefit} ({matter_type}, {}): plan pays {}",
        state.to_uppercase(),
        money(plan_fee_cents)
    )];
    parts.extend(hourly_cents.map(|cents| format!("beyond the benefit {}/hr", money(cents))));
    parts.extend(flat_cents.map(|cents| format!("beyond the benefit {} flat", money(cents))));
    parts.push(format!("since {since}"));
    parts.join(" · ")
}

/// A Legal Plan Claim snapshot, including the Time Entries used to measure its work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanClaimRow {
    id: uuid::Uuid,
    plan: String,
    case_number: String,
    benefit: String,
    service_date: String,
    minutes: Option<i32>,
    covered_minutes: Option<i32>,
    annotation_price: Option<String>,
    status: String,
    projected: Option<String>,
    filed: Option<String>,
    outstanding: Option<String>,
    received: String,
    time_entry_ids: Vec<uuid::Uuid>,
}

impl PlanClaimRow {
    fn coverage(&self) -> Option<String> {
        let cap = self.covered_minutes?;
        let used = self.minutes?.min(cap);
        let remaining = cap - used;
        Some(format!("{used} of {cap} used · {remaining} remaining"))
    }
}

/// Source and service date awaiting a lawyer's billing decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationRow {
    pub attorney_id: uuid::Uuid,
    pub id: String,
    pub change_id: String,
    /// Repository URL for the staged commit, when the Project has a forge link.
    pub change_url: Option<String>,
    pub attorney: String,
    pub hours: String,
    pub date: String,
    #[serde(default)]
    pub minutes: i32,
}

/// One of the matter's invoices from the Matter Invoice ledger — the same
/// rows the client page's client-safe `InvoiceView` renders. A Stripe
/// invoice links to the Stripe dashboard.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InvoiceRow {
    pub ledger_id: String,
    pub stripe_account_bound: bool,
    /// The Stripe dashboard link for a Stripe invoice.
    #[serde(default)]
    pub stripe_url: Option<String>,
    /// Where the invoice came from: `stripe`, `check`, `in_person`, …
    #[serde(default)]
    pub source: String,
    pub reference: String,
    pub status: String,
    /// Formatted total, e.g. `$3,333.00`.
    pub amount: String,
    /// Formatted paid-to-date, e.g. `$1,000.00`.
    pub paid: String,
    /// Outstanding balance from the Matter Invoice ledger.
    #[serde(default)]
    pub balance: String,
    #[serde(default)]
    pub replacement: Option<InvoiceReplacementView>,
    /// The date the invoice was issued, `yyyy-mm-dd`.
    pub issued_on: String,
    /// `true` once its payments settle it.
    pub settled: bool,
    /// The bank account its payment lands in; `None` for money recorded outside Stripe.
    #[serde(default)]
    pub paid_into: Option<PaidInto>,
}

/// Comparison the lawyer reviews before a replacement may be sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceReplacementView {
    pub original_reference: String,
    pub original_total: String,
    pub carried: String,
    pub approved: bool,
}

/// One expense on the matter — a receipt-backed third-party charge
/// (`store::project_costs`), the same rows the project-costs JSON API serves.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExpenseRow {
    #[serde(default)]
    pub id: Option<uuid::Uuid>,
    /// ISO `yyyy-mm-dd` — the date the charge occurred.
    pub occurred_on: String,
    pub payee: String,
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub receipt_id: Option<uuid::Uuid>,
    /// Formatted amount, e.g. `$421.00`.
    pub amount: String,
    #[serde(default)]
    pub amount_cents: i64,
    #[serde(default)]
    pub currency: String,
    /// The stored words for the two statuses, presentation-cased —
    /// `Estimated`/`Confirmed` and `Unbilled`/`Reserved`/`Invoiced`/`Resolved`.
    pub amount_status: String,
    #[serde(default)]
    pub unmatched: bool,
    pub billing_status: String,
}

/// The fee structures that price this matter's new work: the viewer's own
/// resolved hourly rate and the matter's agreed flat fee, if any.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FeeStructureView {
    /// The viewer's hourly rate on this matter today — the matter override
    /// over the firm default, resolved for today's date. `None` when no rate
    /// is on file (new billable time cannot be priced) or the deployment has
    /// no PostgreSQL configured.
    pub hourly_rate: Option<String>,
    /// The viewer's firm default and this matter's override history.
    pub rate_history: Vec<RateHistoryRow>,
    /// The matter's current agreed flat fee, server-formatted. `None` when
    /// none is agreed — the matter bills hourly.
    pub flat_fee: Option<String>,
    /// The matter's lawyers and clerks with the rate that governs each today, its Lawyer DRIs first.
    #[serde(default)]
    pub team: Vec<TeamRateRow>,
    /// Whether the viewer edits the team's rates here: a Lawyer DRI of the matter or a principal of its firm.
    #[serde(default)]
    pub edit_team: bool,
    /// A principal whose default applies to only this Firm may edit it here.
    #[serde(default)]
    pub edit_firm_default: bool,
}

/// One lawyer or clerk in the matter's editable rate list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRateRow {
    pub person_id: uuid::Uuid,
    pub name: String,
    /// The matter role in words, such as `Lead lawyer` or `Clerk`.
    pub role: String,
    /// The governing rate in dollars, as the input shows it (`250.00`); empty when none is on file.
    pub hourly_rate: String,
    /// Where that rate comes from: `Matter rate`, `Firm default`, or `No rate`.
    pub source: String,
}

/// One dated Attorney Rate visible from this matter's Fee structure section.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateHistoryRow {
    pub scope: String,
    pub effective_on: String,
    pub hourly_rate: String,
}

/// The matter's rate list: every lawyer and clerk on it with the rate that governs them here. A Lawyer DRI of the
/// matter or a principal of its firm edits it in place; one save adds a dated matter rate for each changed row.
#[component]
fn TeamRates(
    code: String,
    csrf: String,
    today: String,
    team: Vec<TeamRateRow>,
    edit: bool,
) -> Element {
    if team.is_empty() {
        return rsx! {
            p { class: "nav-muted", "No lawyers or clerks are on this matter yet." }
        };
    }
    let rows = rsx! {
        for row in team.iter() {
            tr {
                th { scope: "row", "{row.name}" }
                td { "{row.role}" }
                td { "{row.source}" }
                td {
                    if edit {
                        input { r#type: "hidden", name: "person", value: "{row.person_id}" }
                        input { class: "nav-input", name: "hourly_rate", r#type: "number", min: "0", step: "0.01",
                            value: "{row.hourly_rate}", aria_label: "Hourly rate for {row.name}" }
                    } else if row.hourly_rate.is_empty() {
                        "—"
                    } else {
                        "${row.hourly_rate}"
                    }
                }
            }
        }
    };
    let table = rsx! {
        div { class: "nav-table-wrap",
            table { class: "nav-table matter-billing-team-rates",
                thead { tr {
                    th { scope: "col", "Person" }
                    th { scope: "col", "Role" }
                    th { scope: "col", "Rate source" }
                    th { scope: "col", "Hourly rate" }
                } }
                tbody { {rows} }
            }
        }
    };
    rsx! {
        h4 { "Team rates" }
        if edit {
            form { class: "matter-billing-team-rates-form", method: "post", action: "/app/projects/{code}/rates",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                {table}
                label { class: "nav-label", "Effective on"
                    input { class: "nav-input", name: "effective_on", r#type: "date", value: "{today}", required: true }
                }
                button { class: "nav-btn", r#type: "submit", "Save rates" }
            }
        } else {
            {table}
            p { class: "nav-muted",
                "Only the matter’s lead attorney or a principal of its firm changes these rates. "
                a { href: crate::billing_pages::RATES_PATH, "See every rate" }
                "."
            }
        }
    }
}

/// The calling attorney's open Timer — the durable row, recovered from
/// `started_at` however the tab was left. One open timer per attorney,
/// firm-wide; the widget shows it wherever the attorney works.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TimerView {
    /// Elapsed `h:mm:ss` as of this render, computed server-side from `started_at`.
    pub elapsed: String,
    /// The note the timer was started with, pre-filling the capture form.
    pub note: Option<String>,
    /// `true` when the timer runs on the matter being viewed — the only case
    /// the stop and discard controls render for. A timer running on another
    /// matter renders as a link to that matter: the doors are matter-scoped,
    /// so the capture happens there.
    pub on_this_matter: bool,
    /// The other matter's code and name, when the timer runs there.
    pub other_matter_code: Option<String>,
    pub other_matter_name: Option<String>,
}

/// `h:mm:ss` for a stopwatch display — hours unbounded, minutes and seconds
/// zero-padded. Pure, so the server's no-JS label and the ticker agree.
#[must_use]
pub fn format_elapsed(total_seconds: i64) -> String {
    let seconds = total_seconds.max(0);
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    format!("{hours}:{minutes:02}:{secs:02}")
}

/// One composed line of the generate-invoice preview: the work described the
/// way the invoice will say it, and its price.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PreviewLine {
    pub description: String,
    /// The line's priced amount, server-formatted from integer cents.
    pub amount: String,
    /// The expense this line bills, which the lawyer may leave off this invoice (or put back); none for time.
    #[serde(default)]
    pub expense: Option<uuid::Uuid>,
}

/// The expenses a lawyer left off this invoice, as the preview's `hold` carries them: comma-separated ids.
#[must_use]
pub fn held_expenses(hold: Option<&str>) -> Vec<uuid::Uuid> {
    hold.unwrap_or_default()
        .split(',')
        .filter_map(|id| id.trim().parse().ok())
        .collect()
}

/// The preview's address with `hold` as given, keeping the work-through date.
fn preview_href(code: &str, through: Option<chrono::NaiveDate>, hold: &[uuid::Uuid]) -> String {
    use std::fmt::Write as _;
    let mut href = format!("/app/projects/{code}/billing?confirm=1");
    if let Some(through) = through {
        let _ = write!(href, "&through={through}");
    }
    if !hold.is_empty() {
        let ids: Vec<String> = hold.iter().map(ToString::to_string).collect();
        let _ = write!(href, "&hold={}", ids.join(","));
    }
    href
}

/// A governed state trust account available for a separately reviewed advance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvanceDepositView {
    pub request_id: uuid::Uuid,
    pub account: String,
    pub state: String,
}

/// The generate-invoice action's state, composed server-side as a preview of
/// the very composition the command runs — the same lines, in the same
/// order, priced by the same snapshot rules.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // Independent states of one preview, each rendered on its own.
pub struct GenerateInvoiceView {
    pub through: Option<chrono::NaiveDate>,
    /// `true` when raising would compose at least one line — the action is
    /// enabled only in this state, and the empty state explains what would
    /// make it true.
    pub ready: bool,
    /// The composed preview lines, in invoice order.
    pub lines: Vec<PreviewLine>,
    /// The composed total, server-formatted from integer cents.
    pub total: String,
    /// `true` when an earlier attempt's billing batch is still pending — the
    /// next raise resumes that exact batch rather than composing anew.
    pub resuming: bool,
    /// `true` when the matter bills its agreed flat fee instead of itemized
    /// time — the preview shows the fee as one line, not the covered hours.
    pub flat_fee: bool,
    /// When the compose is refused by rule rather than by emptiness, the
    /// reason shown in the empty state or the confirmation step.
    #[serde(default)]
    pub note: Option<String>,
    /// The fingerprint of THIS compose. The confirm step carries it back,
    /// and the command re-verifies it against a fresh compose before raising
    /// — work logged or edited since the preview re-opens the review.
    #[serde(default)]
    pub digest: String,
    /// Stripe draft destination, when this matter uses Stripe.
    #[serde(default)]
    pub stripe_iolta: Option<bool>,
    #[serde(default)]
    pub trust_state: Option<String>,
    #[serde(default)]
    pub advance: Option<AdvanceDepositView>,
    /// The expenses left off this invoice, shown so each can be put back.
    #[serde(default)]
    pub held: Vec<PreviewLine>,
    /// Sent invoices still open on the matter: work on one of them must not be billed again.
    #[serde(default)]
    pub open_invoices: Vec<String>,
}

/// The human word and chip tone for an entry's billing status. `Reserved`
/// means the work is drawn into a pending billing batch — no invoice holds
/// it yet, and it can no longer be written off.
fn status_label(billing_status: &str) -> &'static str {
    match billing_status {
        "reserved" => "Reserved",
        "invoiced" => "Invoiced",
        "written_off" => "Written off",
        _ => "Unbilled",
    }
}

fn status_tone(billing_status: &str) -> BadgeTone {
    match billing_status {
        "reserved" => BadgeTone::Review,
        "invoiced" => BadgeTone::Ready,
        "written_off" => BadgeTone::Blocked,
        _ => BadgeTone::Next,
    }
}

/// Where an entry came from, in the tab's vocabulary — a bordered neutral
/// pill, the way the design system marks provenance.
fn source_label(source: &str) -> &'static str {
    match source {
        "timer" => "Timer",
        "jujutsu" => "Jujutsu",
        _ => "Manual",
    }
}

/// The human word and chip tone for an expense's billing status.
fn expense_billing_label(billing_status: &str) -> &'static str {
    match billing_status {
        "reserved" => "Reserved",
        "invoiced" => "Invoiced",
        "resolved" => "Resolved",
        _ => "Unbilled",
    }
}

/// Whether a lawyer may delete the expense: anything not drawn into an invoice (Waleed, 2026-12-07).
fn expense_deletable(billing_status: &str) -> bool {
    matches!(billing_status, "unbilled" | "resolved")
}

fn expense_billing_tone(billing_status: &str) -> BadgeTone {
    match billing_status {
        "reserved" => BadgeTone::Review,
        "invoiced" => BadgeTone::Ready,
        "resolved" => BadgeTone::Blocked,
        _ => BadgeTone::Next,
    }
}

/// The human word and chip tone for an expense's amount status.
fn expense_amount_label(amount_status: &str) -> &'static str {
    match amount_status {
        "confirmed" => "Confirmed",
        _ => "Estimated",
    }
}

fn expense_amount_tone(amount_status: &str) -> BadgeTone {
    match amount_status {
        "confirmed" => BadgeTone::Source,
        _ => BadgeTone::Review,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct WorkspaceTimer {
    code: String,
    elapsed: String,
}

#[server]
async fn get_workspace_timer() -> Result<Option<WorkspaceTimer>, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(workspace_timer_data())).await
}

#[cfg(feature = "server")]
async fn workspace_timer_data() -> Result<Option<WorkspaceTimer>, ServerFnError> {
    let role = crate::admin_listing::require_lawyer().await?;
    let Some(actor) = crate::admin_listing::injected_person_id().await else {
        return Ok(None);
    };
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    let Some(timer) = store::timers::running_for_person(&pg, actor)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?
    else {
        return Ok(None);
    };
    let db = consume_context::<store::application_store::ApplicationStore>();
    let projects = store::access::visible_projects_as_lawyer(
        &db,
        Some(actor),
        crate::lawyer_dashboard::store_role(role),
    )
    .await
    .map_err(crate::lawyer_project_detail::server_error)?;
    Ok(projects
        .into_iter()
        .find(|p| p.id == timer.project_id)
        .map(|p| WorkspaceTimer {
            code: p.code,
            elapsed: crate::project_billing::format_elapsed(
                (chrono::Utc::now() - timer.started_at).num_seconds(),
            ),
        }))
}

#[component]
pub(crate) fn RunningTimer() -> Element {
    let resource = use_server_future(get_workspace_timer)?;
    let value = resource.read();
    let Some(Ok(Some(timer))) = value.as_ref() else {
        return rsx! {};
    };
    rsx! {
        a { class: "nav-link", href: "/app/projects/{timer.code}/billing",
            "Running timer " span { role: "timer", "{timer.elapsed}" }
        }
    }
}

/// What the redesign's timer menus need: the running timer, the matters a timer can start on, and the form token.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct TimerMenu {
    running: Option<WorkspaceTimer>,
    matters: Vec<(String, String)>,
    csrf: String,
}

#[server]
async fn get_timer_menu() -> Result<TimerMenu, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(timer_menu_data())).await
}

#[cfg(feature = "server")]
async fn timer_menu_data() -> Result<TimerMenu, ServerFnError> {
    use dioxus_fullstack_core::FullstackContext;
    let role = crate::admin_listing::require_lawyer().await?;
    let actor = crate::admin_listing::injected_person_id().await;
    let db = consume_context::<store::application_store::ApplicationStore>();
    let mut projects = store::access::visible_projects_as_lawyer(
        &db,
        actor,
        crate::lawyer_dashboard::store_role(role),
    )
    .await
    .map_err(crate::lawyer_project_detail::server_error)?;
    projects.sort_by_key(|a| a.name.to_lowercase());
    let axum::Extension(csrf) =
        FullstackContext::extract::<axum::Extension<crate::csrf::CsrfToken>, _>().await?;
    Ok(TimerMenu {
        running: workspace_timer_data().await?,
        matters: projects.into_iter().map(|p| (p.code, p.name)).collect(),
        csrf: csrf.0,
    })
}

/// Where a timer control sits: the top bar's chip, or the billing pages' bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimerPlace {
    TopBar,
    BillingBar,
}

/// The redesign's timer (Waleed's prototypes, `navigator/v1` and `billing/v1`). With no timer running, Start timer
/// opens a menu to pick the matter; with one running, it shows the elapsed time and the matter, and Stop opens a menu
/// that saves the time as an entry. Both return to the page they were used on. A viewer who keeps no time (a clerk)
/// sees nothing.
#[component]
pub(crate) fn TimerControl(place: TimerPlace) -> Element {
    let resource = use_server_future(get_timer_menu)?;
    let value = resource.read();
    let Some(Ok(menu)) = value.as_ref() else {
        return rsx! {};
    };
    let (start_id, stop_id) = match place {
        TimerPlace::TopBar => ("timer-start-top", "timer-stop-top"),
        TimerPlace::BillingBar => ("timer-start-bar", "timer-stop-bar"),
    };
    let csrf = menu.csrf.clone();
    let start_menu = rsx! {
        div { id: "{start_id}", class: "pop-source", "popover": "manual",
            form { class: "timer-menu", method: "post", action: "", "data-timer-start": "true",
                div { class: "eyebrow", "Start a timer on" }
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                input { r#type: "hidden", name: "return_to", value: "", "data-return-here": "true" }
                select { class: "nav-timer-matter field", "data-timer-matter": "true", required: true, "aria-label": "Matter",
                    option { value: "", "Select a matter" }
                    for (code, name) in &menu.matters {
                        option { value: "{code}", "{name}" }
                    }
                }
                input { class: "nav-timer-note field", name: "note", placeholder: "Note (optional)", "aria-label": "Note" }
                button { class: "nav-timer-go btn primary", r#type: "submit",
                    span { style: "display:inline-flex;width:12px;height:12px", {crate::redesign::ic("play")} }
                    "Start"
                }
            }
        }
    };
    match (&menu.running, place) {
        (None, TimerPlace::TopBar) => rsx! {
            button { class: "nav-timer timer-chip", r#type: "button", "data-pop": "{start_id}", "popovertarget": "{start_id}", "aria-haspopup": "menu", "aria-label": "Start timer",
                {crate::redesign::ic("clock")}
                span { class: "tlabel", "Start timer" }
            }
            {start_menu}
        },
        (None, TimerPlace::BillingBar) => rsx! {
            button { class: "nav-timer timer", r#type: "button", "data-pop": "{start_id}", "popovertarget": "{start_id}", "aria-haspopup": "menu",
                span { style: "display:inline-flex;width:12px;height:12px", {crate::redesign::ic("play")} }
                span { class: "t-full", "Start timer" }
                span { class: "t-short", "Timer" }
            }
            {start_menu}
        },
        (Some(timer), place) => {
            let stop_menu = rsx! {
                div { id: "{stop_id}", class: "pop-source", "popover": "manual",
                    form { class: "timer-menu", method: "post", action: "/app/projects/{timer.code}/timer/stop",
                        div { class: "eyebrow", "Stop the timer on {timer.code}" }
                        input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                        input { r#type: "hidden", name: "return_to", value: "", "data-return-here": "true" }
                        input { class: "nav-timer-note field", name: "description", required: true, placeholder: "What you worked on", "aria-label": "Description" }
                        label { class: "nav-timer-billable", input { class: "nav-checkbox", r#type: "checkbox", name: "billable", checked: true } " Billable" }
                        button { class: "nav-timer-go btn primary", r#type: "submit", "Stop and save" }
                        a { class: "mi", href: "/app/projects/{timer.code}/billing", "Open the matter’s Billing tab" }
                    }
                }
            };
            match place {
                TimerPlace::TopBar => rsx! {
                    button { class: "nav-timer timer-chip on", r#type: "button", "data-pop": "{stop_id}", "popovertarget": "{stop_id}", "aria-haspopup": "menu",
                        span { class: "pulse" }
                        span { role: "timer", "{timer.elapsed}" }
                        span { class: "tlabel", "{timer.code}" }
                    }
                    {stop_menu}
                },
                TimerPlace::BillingBar => rsx! {
                    div { class: "timer running",
                        span { class: "dot" }
                        span { class: "clock num", role: "timer", "{timer.elapsed}" }
                        span { class: "mt", "{timer.code}" }
                        button { class: "nav-timer-stop", r#type: "button", "data-pop": "{stop_id}", "popovertarget": "{stop_id}", "aria-haspopup": "menu", "Stop" }
                    }
                    {stop_menu}
                },
            }
        }
    }
}

/// The matter header's running-timer widget, rendered on every tab. The
/// Postgres row is the source of truth; the elapsed label is as of the render.
#[component]
pub fn MatterTimer(code: String, csrf: String, timer: TimerView) -> Element {
    let elapsed = timer.elapsed.clone();
    let note = timer.note.clone().unwrap_or_default();
    rsx! {
        div { class: "matter-timer",
            if timer.on_this_matter {
                span {
                    class: "matter-timer__elapsed",
                    role: "timer",
                    "aria-label": "Timer running for {elapsed}",
                    "{elapsed}"
                }
                span { class: "matter-timer__note", "timer running" }
                form {
                    class: "lawyer-detail__inline-form matter-timer-stop-form",
                    method: "post",
                    action: "/app/projects/{code}/timer/stop",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    // Editable before capture: the stop creates the entry in
                    // one transaction, so the description and billable choice
                    // the attorney wants recorded ride the same submit — an
                    // empty description can no longer reach the store, and
                    // no-charge time stays possible.
                    {Field::text("Description", "description", note.clone())
                        .required()
                        .help("What the client's invoice will say.")
                        .render()}
                    {Field::checkbox("Billable", "billable", "on", true).render()}
                    button {
                        class: "nav-btn nav-btn--secondary matter-timer-stop",
                        r#type: "submit",
                        "Stop"
                    }
                }
                form {
                    class: "lawyer-detail__inline-form",
                    method: "post",
                    action: "/app/projects/{code}/timer/discard",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    button {
                        class: "nav-btn nav-btn--secondary matter-timer-discard",
                        r#type: "submit",
                        "Discard"
                    }
                }
            } else {
                span {
                    class: "matter-timer__elapsed",
                    role: "timer",
                    "{elapsed}"
                }
                span { class: "matter-timer__note", "timer running on " }
                if let (Some(other_code), Some(other_name)) =
                    (timer.other_matter_code.clone(), timer.other_matter_name.clone())
                {
                    a {
                        class: "nav-link",
                        href: "/app/projects/{other_code}/billing",
                        "{other_name}"
                    }
                } else {
                    span { "another matter" }
                }
            }
        }
    }
}

/// `Nov 3, 2026` from `2026-11-03`; anything else as it came.
pub(crate) fn display_date(day: &str) -> String {
    chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .map_or_else(|_| day.to_string(), |d| d.format("%b %-d, %Y").to_string())
}

/// A confirmed, unbilled expense can still be linked to an issued invoice.
fn cost_linkable(row: &ExpenseRow) -> bool {
    row.amount_status == "confirmed" && row.billing_status == "unbilled"
}

/// One line that links a time entry or expense to an issued invoice: the invoice picker and its button.
#[component]
fn InvoiceLink(
    action: String,
    csrf: String,
    item: String,
    invoices: Vec<(String, String)>,
    submit: &'static str,
) -> Element {
    let field = format!("invoice{}", action.replace('/', "-"));
    rsx! {
        form { class: "invoice-link", method: "post", action: "{action}",
            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
            label { class: "nav-visually-hidden", r#for: "{field}", "Issued invoice for {item}" }
            select { class: "nav-input", id: "{field}", name: "invoice", required: true,
                option { value: "", "Choose invoice" }
                for (id, reference) in invoices {
                    option { value: "{id}", "{reference}" }
                }
            }
            button { class: "nav-btn", "{submit}" }
        }
    }
}

/// The Billing tab: the matter's money, as `MyCase` and Clio render it —
/// time on the matter (with its durable timer), the fee structures that
/// price new work, the matter's invoices, the receipt-backed expenses,
/// and the client-trust position.
///
/// Every write is a native-form POST to the matter's time-tracking handlers,
/// which re-ask the same authorization this page was rendered under. The
/// invoice list reads the Matter Invoice ledger.
#[component]
pub fn BillingTab(
    #[props(default = crate::sections::page::MatterTab::Billing)]
    section: crate::sections::page::MatterTab,
    code: String,
    csrf: String,
    /// The `?error=` flash a refused write redirected back with.
    #[props(default)]
    error: Option<String>,
    /// `true` when the URL carries `?confirm=1` — the compose is shown and
    /// the confirm step replaces the action's first button.
    #[props(default)]
    confirming: bool,
    timer: Option<TimerView>,
    entries: Vec<TimeEntryRow>,
    #[props(default)] claims: Vec<PlanClaimRow>,
    /// The linked Legal Plan and its rates; `None` when the matter has no Legal Plan.
    #[props(default)]
    legal_plan: Option<LegalPlanView>,
    #[props(default)] annotations: Vec<AnnotationRow>,
    fees: FeeStructureView,
    invoices: Vec<InvoiceRow>,
    expenses: Vec<ExpenseRow>,
    trust: TrustView,
    /// The generate-invoice action's composed state, computed server-side.
    generate: GenerateInvoiceView,
    /// Today as `yyyy-mm-dd`, pre-filling the log-time form's date.
    today: String,
    /// The Billing dashboard's new-entry drawer, set to this matter. `None` (no signed-in attorney, or no
    /// time store) offers no way to log time here.
    #[props(default)]
    entry: Option<crate::billing_entry::EntryForm>,
    /// Billing's New expense drawer, set to this matter. `None` offers no way to add an expense here.
    #[props(default)]
    expense: Option<crate::billing_expenses::ExpenseForm>,
) -> Element {
    let can_edit_time = entries.iter().any(|row| row.editable);
    let plan_linked = legal_plan.is_some();
    let linked_claims: std::collections::HashMap<_, _> = claims
        .iter()
        .flat_map(|claim| {
            claim
                .time_entry_ids
                .iter()
                .map(move |entry| (entry.to_string(), claim.id))
        })
        .collect();
    let linkable_invoices: Vec<_> = invoices
        .iter()
        .filter(|row| row.source == "stripe" && matches!(row.status.as_str(), "sent" | "paid"))
        .collect();
    // The Invoice column appears only when some row can still be linked to an issued Stripe invoice.
    let link_time = !linkable_invoices.is_empty()
        && entries.iter().any(|row| {
            row.billable && row.billing_status == "unbilled" && !linked_claims.contains_key(&row.id)
        });
    let link_costs = !linkable_invoices.is_empty()
        && expenses
            .iter()
            .any(|row| row.id.is_some() && cost_linkable(row));
    let rate_error = error.as_deref().is_some_and(|message| {
        message.contains("hourly rate") || message.contains("rate for this matter")
    });
    let reviews: Vec<_> = annotations
        .iter()
        .map(|row| {
            let matches: Vec<_> = claims
                .iter()
                .filter(|claim| {
                    claim.annotation_price.is_some()
                        && claim.service_date == row.date
                        && claim.minutes.is_none_or(|minutes| minutes == row.minutes)
                })
                .collect();
            (row, matches)
        })
        .collect();
    let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
    for row in &annotations {
        groups
            .entry((row.attorney_id, &row.attorney, &row.date))
            .or_default()
            .push(row);
    }
    rsx! {
        section { class: "lawyer-detail__section lawyer-detail__billing",
            h2 { "{section.label()}" }
            if let Some(error) = error {
                p { class: "nav-form-error", role: "alert", "{error}"
                    if rate_error {
                        " " a { href: "#fee-structure", "Go to Fee structure" }
                    }
                }
            }
            if section != crate::sections::page::MatterTab::Transactions {
            section { id: "fee-structure", class: "lawyer-detail__subsection matter-billing-fees",
                h3 { "Fee structure" }
                if let Some(plan) = legal_plan {
                    p { class: "matter-billing-basis", "Billed through a Legal Plan: " strong { "{plan.label}" } "." }
                    if !plan.rates.is_empty() {
                        ul { class: "matter-billing-plan-rates",
                            for rate in plan.rates.iter() {
                                li { "{rate}" }
                            }
                        }
                    }
                } else {
                    p { class: "matter-billing-basis", "No Legal Plan. The client is billed directly under this matter's own fee terms." }
                }
                if let Some(rate) = fees.hourly_rate.clone() {
                    p { class: "matter-billing-current-rate", "Effective today, your hourly rate is " strong { "{rate} per hour" } "." }
                } else if !plan_linked {
                    p { class: "nav-callout matter-billing-current-rate", role: "status",
                        "No hourly rate is on file for you on this matter — new billable time cannot be priced until one is recorded."
                    }
                }
                if plan_linked {
                    p { "Legal plan time uses the verified terms on the selected claim. Review the claim before approving time." }
                }
                p { class: "nav-muted",
                    "A matter override takes effect on its effective date. Otherwise, your firm-wide rate applies. New rates never change Time Entries already recorded."
                }
                TeamRates { code: code.clone(), csrf: csrf.clone(), today: today.clone(), team: fees.team.clone(), edit: fees.edit_team }
                if fees.edit_firm_default {
                    form { class: "nav-form", method: "post", action: "/app/projects/{code}/rates/firm-default",
                        input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                        fieldset {
                            legend { "Set your Firm default hourly rate" }
                            label { "Dollars per hour"
                                input { class: "nav-input", name: "hourly_rate", r#type: "number", min: "0",
                                    step: "0.01", required: true }
                            }
                            label { "Effective date"
                                input { class: "nav-input", name: "effective_on", r#type: "date", value: "{today}",
                                    required: true }
                            }
                            button { class: "nav-button", r#type: "submit", "Save Firm default" }
                        }
                    }
                }
                if !fees.rate_history.is_empty() {
                    h4 { "Rate history" }
                    div { class: "nav-table-wrap",
                        table { class: "nav-table matter-billing-rate-history",
                            thead { tr {
                                th { scope: "col", "Scope" }
                                th { scope: "col", "Effective on" }
                                th { scope: "col", "Hourly rate" }
                            } }
                            tbody {
                                for row in fees.rate_history.iter() {
                                    tr {
                                        td { "{row.scope}" }
                                        td { "{row.effective_on}" }
                                        td { "{row.hourly_rate}" }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(fee) = fees.flat_fee.clone() {
                    p { "Flat fee agreed: {fee} — billed as one line covering the matter's unbilled time." }
                } else {
                    p { class: "nav-muted", "No flat fee is recorded. The signed engagement governs hourly and contingent fees." }
                }
            }

            section { class: "lawyer-detail__subsection matter-billing-review",
                h3 { "Time awaiting review" }
                if annotations.is_empty() {
                    p { class: "nav-muted", "No recorded Jujutsu time awaits review." }
                }
                for ((_, attorney, date), rows) in groups.iter().filter(|(_, rows)| (2..=50).contains(&rows.len())) {
                    form { class: "nav-form", method: "post", action: "/app/projects/{code}/billing-annotations/group/review",
                        input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                        fieldset {
                            legend { "Review together · {attorney} · {date}" }
                            ul {
                                for row in rows {
                                    li {
                                        label {
                                            input { class: "nav-checkbox", r#type: "checkbox", name: "annotation", value: "{row.id}", checked: true }
                                            " {row.change_id} · {row.hours} hours"
                                        }
                                        if let Some(url) = &row.change_url {
                                            " " a { href: "{url}", target: "_blank", rel: "noopener noreferrer", "Open change" }
                                        }
                                    }
                                }
                            }
                            label { class: "nav-label", "Description for these entries"
                                input { class: "nav-input", name: "note", required: true, maxlength: "2000" }
                            }
                            if !plan_linked {
                                button { class: "nav-btn", name: "decision", value: "bill", "Approve group" }
                            }
                            button { class: "nav-btn", name: "decision", value: "no_charge", "Approve group at no charge" }
                        }
                    }
                }
                for (row, matches) in &reviews {
                    form { key: "{row.id}", class: "nav-form",
                        method: "post", action: "/app/projects/{code}/billing-annotations/{row.id}/review",
                        input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                        fieldset {
                            legend { "{row.hours} hours · {row.attorney} · {row.date}" }
                            p { "Jujutsu change "
                                if let Some(url) = row.change_url.as_ref() {
                                    a { href: "{url}", target: "_blank", rel: "noopener noreferrer", code { "{row.change_id}" } }
                                } else {
                                    code { "{row.change_id}" }
                                }
                                " · review the patch before approving time."
                            }
                            label { class: "nav-label", "Invoice description or reason for denial"
                                input { class: "nav-input", name: "note", required: true, maxlength: "2000" }
                            }
                            if !matches.is_empty() {
                                label { class: "nav-label", "Legal plan claim"
                                    select { class: "nav-input", name: "claim_id",
                                        option { value: "", "Select a claim" }
                                        for claim in matches {
                                            option { value: "{claim.id}",
                                                "{claim.benefit} · {claim.annotation_price.as_deref().unwrap_or_default()}" }
                                        }
                                    }
                                }
                            }
                            div { class: "lawyer-detail__actions",
                                if !matches.is_empty() {
                                    button { class: "nav-btn", r#type: "submit", name: "decision", value: "plan_claim", "Approve to claim" }
                                }
                                button { class: "nav-btn", r#type: "submit", name: "decision", value: "bill",
                                    if plan_linked { "Approve for direct invoice" } else { "Approve billable time" }
                                }
                                button { class: "nav-btn nav-btn--secondary", r#type: "submit", name: "decision", value: "no_charge", "Record at no charge" }
                                button { class: "nav-btn nav-btn--secondary", r#type: "submit", name: "decision", value: "deny", "Deny" }
                            }
                        }
                    }
                }
            }
            section { class: "lawyer-detail__subsection matter-billing-time",
                h3 { "Time" }
                if timer.is_none() {
                    FormCard {
                        title: "Start the timer".to_string(),
                        action: "/app/projects/{code}/timer/start",
                        submit_label: "Start timer".to_string(),
                        heading: Heading::H2,
                        csrf_token: Some(csrf.clone()),
                        fields: vec![
                            Field::text("Note", "note", "")
                                .placeholder("Drafting the motion to compel")
                                .help("Optional now; it pre-fills the description when the timer stops."),
                        ],
                    }
                }
                if entry.is_some() || can_edit_time {
                    document::Stylesheet { href: crate::billing_entry::STYLESHEET_HREF }
                    if entry.is_some() {
                        document::Script { src: crate::billing_entry::SCRIPT_SRC, defer: true }
                    }
                    div { class: "billing-app matter-time-entry", "data-today": "{today}",
                        if let Some(form) = entry.as_ref() {
                            div { class: "matter-time-entry__bar",
                                {crate::billing_entry::new_entry_button()}
                                span { class: "muted", "In tenths of an hour, the same entry as Billing" }
                            }
                            {crate::billing_entry::drawers(form)}
                        }
                        if can_edit_time {
                            {crate::billing_entry::activity_datalist(crate::components::PROJECT_EDIT_ACTIVITY_LIST)}
                        }
                        for row in entries.iter().filter(|row| row.editable) {
                            {
                                crate::components::project_edit_drawer(
                                    &format!("entry-edit-{}", row.id),
                                    &csrf,
                                    &format!("/app/projects/{code}/{}", section.segment()),
                                    entry.as_ref().and_then(|form| form.matters.first()).map(|matter| matter.name.as_str()),
                                    row,
                                )
                            }
                        }
                    }
                }
                if entries.is_empty() {
                    Empty {
                        title: "No time logged on this matter yet".to_string(),
                    }
                } else {
                    div { class: "nav-table-wrap",
                        table { class: "nav-table matter-billing-entries",
                            thead {
                                tr {
                                    th { scope: "col", "Date" }
                                    th { scope: "col", "Attorney" }
                                    th { scope: "col", "Description" }
                                    th { scope: "col", "Hours" }
                                    th { scope: "col", "Amount" }
                                    th { scope: "col", "Source" }
                                    th { scope: "col", "Status" }
                                    if link_time { th { scope: "col", "Invoice" } }
                                }
                            }
                            tbody {
                                for row in entries.iter() {
                                    tr { key: "{row.id}",
                                        class: row.editable.then_some("matter-time-entry--editable"),
                                        td { class: "nowrap", "{display_date(&row.performed_on)}" }
                                        td { "{row.attorney}" }
                                        td {
                                            if row.editable {
                                                button { class: "nav-row-open matter-time-entry__edit", r#type: "button",
                                                    "aria-haspopup": "dialog", "aria-controls": "entry-edit-{row.id}",
                                                    "command": "show-modal", "commandfor": "entry-edit-{row.id}",
                                                    "{row.description}"
                                                }
                                            } else {
                                                "{row.description}"
                                            }
                                            if let Some(claim_id) = linked_claims.get(&row.id) {
                                                " " a { href: "#claim-{claim_id}", "Included in plan claim" }
                                            }
                                        }
                                        td { "{crate::billing_entry::hours(i64::from(row.minutes))}" }
                                        td {
                                            if row.billable {
                                                "{row.amount.clone().unwrap_or_default()}"
                                            } else {
                                                "—"
                                            }
                                        }
                                        td {
                                            Badge { tone: BadgeTone::Source, "{source_label(&row.source)}" }
                                        }
                                        td {
                                            if linked_claims.contains_key(&row.id) {
                                                Badge { tone: BadgeTone::Source, "Legal plan claim" }
                                            } else {
                                                Badge { tone: status_tone(&row.billing_status), "{status_label(&row.billing_status)}" }
                                            }
                                        }
                                        if link_time {
                                            td {
                                                if row.billable && row.billing_status == "unbilled" && !linked_claims.contains_key(&row.id) {
                                                    InvoiceLink {
                                                        action: format!("/app/projects/{code}/time-entries/{}/invoice", row.id),
                                                        csrf: csrf.clone(),
                                                        item: row.description.clone(),
                                                        invoices: linkable_invoices.iter().map(|i| (i.ledger_id.clone(), i.reference.clone())).collect::<Vec<_>>(),
                                                        submit: "Link time",
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !claims.is_empty() {
                section { class: "lawyer-detail__subsection",
                    h3 { "Legal plan claims" }
                    div { class: "nav-table-wrap",
                        table { class: "nav-table matter-billing-claims",
                            thead { tr {
                                th { scope: "col", "Plan / case number" }
                                th { scope: "col", "Benefit" }
                                th { scope: "col", "Service date" }
                                th { scope: "col", "Actual minutes" }
                                th { scope: "col", "Covered minutes" }
                                th { scope: "col", "Claim status" }
                                th { scope: "col", "Projected fee" }
                                th { scope: "col", "Filed amount" }
                                th { scope: "col", "Approved outstanding" }
                                th { scope: "col", "Net cash received" }
                            } }
                            tbody { for claim in &claims {
                                tr { key: "{claim.id}", id: "claim-{claim.id}",
                                    th { scope: "row", "{claim.plan}" br {} "{claim.case_number}" }
                                    td { "{claim.benefit}" }
                                    td { "{claim.service_date}" }
                                    td { if let Some(minutes) = claim.minutes { "{minutes}" } else { "—" } }
                                    td { {claim.coverage().unwrap_or_else(|| "—".to_owned())} }
                                    td { "{claim.status}" }
                                    td { {claim.projected.as_deref().unwrap_or("Unverified")} }
                                    td { {claim.filed.as_deref().unwrap_or("—")} }
                                    td { {claim.outstanding.as_deref().unwrap_or("—")} }
                                    td { "{claim.received}" }
                                }
                            } }
                        }
                    }
                }
            }

            }
            if section != crate::sections::page::MatterTab::TimeExpenses {
            section { class: "lawyer-detail__subsection matter-billing-generate",
                h3 { "Generate invoice" }
                if confirming && generate.ready {
                    {confirm_step(&code, &csrf, &generate)}
                } else if generate.resuming {
                    p { class: "nav-callout", role: "status",
                        "An earlier invoice attempt for this matter is still pending — raising \
                         again resumes that exact invoice rather than composing a second one. \
                         If it has stayed pending beyond a few minutes, ask support to \
                         reconcile it before raising."
                    }
                    form {
                        class: "lawyer-detail__inline-form",
                        method: "post",
                        action: "/app/projects/{code}/invoices",
                        input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                        button {
                            class: "nav-btn matter-billing-generate-button",
                            r#type: "submit",
                            "Resume the pending invoice"
                        }
                    }
                } else if generate.ready {
                    p { class: "nav-muted",
                        "Review the unbilled work before creating a Stripe draft. Nothing reaches \
                         the client until you send the draft."
                    }
                    form {
                        class: "lawyer-detail__inline-form",
                        method: "post",
                        action: "/app/projects/{code}/invoices",
                        input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                        if !generate.flat_fee {
                            label { class: "nav-label", "Work through (optional)"
                                input { class: "nav-input", r#type: "date", name: "through", max: "{today}" }
                            }
                        }
                        button {
                            class: "nav-btn matter-billing-generate-button",
                            r#type: "submit",
                            "Generate invoice"
                        }
                    }
                } else {
                    Empty {
                        title: "Nothing to invoice yet".to_string(),
                        description: Some(generate.note.clone().unwrap_or_else(|| {
                            "Raising an invoice composes the matter's unbilled billable time and \
                             unbilled confirmed expenses. Log billable time or confirm an expense \
                             above, and this becomes the way to bill it."
                                .to_string()
                        })),
                    }
                }
            }

            if let Some(advance) = generate.advance.as_ref().filter(|_| !confirming && !generate.resuming) {
                {advance_deposit_form(&code, &csrf, advance)}
            }

            section { class: "lawyer-detail__subsection matter-billing-invoices",
                h3 { "Invoices" }
                if invoices.is_empty() {
                    Empty {
                        title: "Nothing billed yet".to_string(),
                        description: Some(
                            "Stripe drafts and invoices for this matter appear here, with money \
                             recorded as collected outside Stripe.".to_string(),
                        ),
                    }
                } else {
                    div { class: "nav-table-wrap",
                        table { class: "nav-table matter-billing-invoice-table",
                            thead {
                                tr {
                                    th { scope: "col", "Issued" }
                                    th { scope: "col", "Reference" }
                                    th { scope: "col", "Paid into" }
                                    th { scope: "col", "Status" }
                                    th { scope: "col", "Total" }
                                    th { scope: "col", "Paid" }
                                    th { scope: "col", "Balance" }
                                }
                            }
                            tbody {
                                for row in invoices.iter() {
                                    tr {
                                        "data-href": row.stripe_url.clone(),
                                        "data-facts": crate::item_drawer::facts("Invoice", &row.reference, &[
                                            ("Issued", &display_date(&row.issued_on)),
                                            ("Paid into", &row.paid_into.as_ref().map_or_else(|| "Outside Stripe".to_owned(), PaidInto::name)),
                                            ("Status", &row.status),
                                            ("Total", &row.amount),
                                            ("Paid", &row.paid),
                                            ("Balance", &row.balance),
                                        ], "Open in Stripe"),
                                        td { class: "nowrap", "{display_date(&row.issued_on)}" }
                                        td {
                                            if let Some(url) = &row.stripe_url {
                                                a {
                                                    href: "{url}",
                                                    title: "Open invoice",
                                                    "{row.reference}"
                                                }
                                            } else {
                                                "{row.reference}"
                                            }
                                        }
                                        td {
                                            if let Some(account) = row.paid_into.clone() { PaidIntoChip { account } } else { "—" }
                                        }
                                        td {
                                            if row.settled {
                                                Badge { tone: BadgeTone::Ready, "{row.status}" }
                                            } else {
                                                Badge { tone: BadgeTone::Review, "{row.status}" }
                                            }
                                        }
                                        td { "{row.amount}" }
                                        td { "{row.paid}" }
                                        td { "{row.balance}"
                                            if let Some(replacement) = &row.replacement {
                                                details {
                                                    summary { "Replacement details" }
                                                    p { "Original {replacement.original_reference}: {replacement.original_total}" }
                                                    p { "Payments carried: {replacement.carried}" }
                                                    p { "Replacement balance: {row.balance}" }
                                                    if !replacement.approved {
                                                        p { "Waiting for the responsible lawyer to approve." }
                                                    }
                                                }
                                            }
                                            if row.stripe_account_bound
                                                && row.status == "draft"
                                                && row.replacement.as_ref().is_none_or(|replacement| replacement.approved)
                                            {
                                                form { method: "post", action: "/app/projects/{code}/invoices/send",
                                                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                                    input { r#type: "hidden", name: "invoice", value: "{row.ledger_id}" }
                                                    button { class: "nav-btn nav-btn--primary", "data-busy-label": "Sending…", "Send reviewed draft" }
                                                }
                                                form { method: "post", action: "/app/projects/{code}/invoices/delete-draft",
                                                    "data-confirm": "Delete this draft in Stripe? It was never sent. Its time and expenses go back to unbilled.",
                                                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                                    input { r#type: "hidden", name: "invoice", value: "{row.ledger_id}" }
                                                    button { class: "nav-btn", "data-busy-label": "Deleting…", "Delete draft" }
                                                }
                                            }
                                            if row.stripe_account_bound {
                                                form { method: "post", action: "/app/projects/{code}/invoices/reconcile",
                                                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                                    input { r#type: "hidden", name: "invoice", value: "{row.ledger_id}" }
                                                    button { class: "nav-btn", "Refresh from Stripe" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            }
            if section != crate::sections::page::MatterTab::Transactions {
            section { class: "lawyer-detail__subsection matter-billing-expenses",
                h3 { "Expenses" }
                if let Some(form) = expense.as_ref() {
                    document::Stylesheet { href: crate::billing_entry::STYLESHEET_HREF }
                    document::Script { src: crate::billing_entry::SCRIPT_SRC, defer: true }
                    div { class: "billing-app matter-time-entry", "data-today": "{today}",
                        div { class: "matter-time-entry__bar",
                            {crate::billing_expenses::new_expense_button(false)}
                            span { class: "muted", "With its receipt, the same entry as Billing › Expenses" }
                        }
                        {crate::billing_expenses::drawer(form)}
                    }
                    {crate::billing_expenses::pending_receipts(&code, &form.pending)}
                }
                if expenses.is_empty() {
                    Empty {
                        title: "No expenses on this matter yet".to_string(),
                        description: Some(
                            "Filing fees, court reporters, postage: add each with its receipt, \
                             and it rides the next invoice generated for the matter."
                                .to_string(),
                        ),
                    }
                } else {
                    {unbilled_expense_summary(&expenses)}
                    div { class: "nav-table-wrap",
                        table { class: "nav-table matter-billing-expense-table",
                            thead {
                                tr {
                                    th { scope: "col", "Date" }
                                    th { scope: "col", "Payee" }
                                    th { scope: "col", "Description" }
                                    th { scope: "col", "Category" }
                                    th { scope: "col", "Amount" }
                                    th { scope: "col", "Amount status" }
                                    th { scope: "col", "Billing" }
                                    if link_costs { th { scope: "col", "Invoice" } }
                                    th { scope: "col", "Receipt" }
                                    th { scope: "col", span { class: "nav-visually-hidden", "Actions" } }
                                }
                            }
                            tbody {
                                for row in expenses.iter() {
                                    tr {
                                        td { class: "nowrap", "{display_date(&row.occurred_on)}" }
                                        td { "{row.payee}" }
                                        td { "{row.description}" }
                                        td { "{row.category}" }
                                        td { "{row.amount}" }
                                        td {
                                            Badge {
                                                tone: expense_amount_tone(&row.amount_status),
                                                if row.unmatched {
                                                    "Unmatched"
                                                } else {
                                                    "{expense_amount_label(&row.amount_status)}"
                                                }
                                            }
                                        }
                                        td {
                                            Badge {
                                                tone: expense_billing_tone(&row.billing_status),
                                                "{expense_billing_label(&row.billing_status)}"
                                            }
                                        }
                                        if link_costs {
                                            td {
                                                if let Some(id) = row.id.filter(|_| cost_linkable(row)) {
                                                    InvoiceLink {
                                                        action: format!("/app/projects/{code}/costs/{id}/invoice"),
                                                        csrf: csrf.clone(),
                                                        item: row.description.clone(),
                                                        invoices: linkable_invoices.iter().map(|i| (i.ledger_id.clone(), i.reference.clone())).collect::<Vec<_>>(),
                                                        submit: "Link expense",
                                                    }
                                                }
                                            }
                                        }
                                        td {
                                            if let Some(id) = row.receipt_id {
                                                a { class: "nav-link", href: "/app/projects/{code}/documents/{id}",
                                                    aria_label: "View receipt for {row.description}", "View receipt" }
                                            } else {
                                                "Receipt missing"
                                            }
                                        }
                                        td {
                                            if let Some(id) = row.id.filter(|_| row.billing_status == "unbilled") {
                                                form { method: "post", action: "/app/projects/{code}/costs/{id}/resolve",
                                                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                                    {Field::text("Resolution reason", "reason", "")
                                                        .id(format!("resolution-reason-{id}"))
                                                        .required()
                                                        .maxlength(1000)
                                                        .render()}
                                                    button { class: "nav-link", r#type: "submit", "Resolve" }
                                                }
                                            }
                                            if let Some(id) = row.id.filter(|_| expense_deletable(&row.billing_status)) {
                                                form { method: "post", action: "/app/projects/{code}/costs/{id}/delete",
                                                    "data-confirm": "Delete this expense? It leaves every list and total, and its receipt can be recorded again.",
                                                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                                                    button { class: "nav-link", r#type: "submit",
                                                        aria_label: "Delete expense {row.description}", "Delete" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            }
            if section != crate::sections::page::MatterTab::TimeExpenses {
            if let Some(activity) = &trust.journal_activity {
                section { class: "lawyer-detail__subsection matter-billing-trust",
                    h3 { "Cleared trust activity" }
                    p { class: "nav-muted", "Bank-reconciled funds in the Firm journal for this matter." }
                    ul {
                        li { "Received: {activity.received}" }
                        li { "Withdrawn: {activity.withdrawn}" }
                        li { "Net cleared activity: {activity.net}" }
                    }
                }
            } else if trust.any {
                section { class: "lawyer-detail__subsection matter-billing-trust",
                    h3 { "Client trust" }
                    p { class: "nav-muted",
                        "Held for this Project in the firm's pooled client trust account, mirrored \
                         from the trust books. Before transferring earned fees to operating, check the invoice, the cleared matter balance and any disputed or reserved funds."
                    }
                    ul {
                        li { "Held: {trust.held}" }
                        li { "Paid in: {trust.deposited}" }
                        li { "Earned and drawn: {trust.drawn}" }
                        li { "Refunded: {trust.refunded}" }
                    }
                    if !trust.allocations.is_empty() {
                        p { class: "nav-muted",
                            "Drawn against this Project's invoices. The pooled transfer these \
                             lines were part of is not a Project-level fact."
                        }
                        ul {
                            for line in trust.allocations.iter() {
                                li {
                                    "{line.amount} to {line.invoice_reference} on {line.occurred_on}"
                                }
                            }
                        }
                    }
                }
            }
            }
        }
    }
}

fn advance_deposit_form(code: &str, csrf: &str, advance: &AdvanceDepositView) -> Element {
    let state = &advance.state;
    let request = advance.request_id.to_string();
    let account = &advance.account;
    rsx! {
        section { class: "lawyer-detail__subsection",
            h3 { "Advance deposit" }
            p { class: "nav-muted", "An unsent Stripe draft for unearned funds." }
            PaidIntoPath { account: PaidInto::trust(Some(state)) }
            form { class: "lawyer-detail__inline-form", method: "post", action: "/app/projects/{code}/invoices",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                input { r#type: "hidden", name: "advance_request", value: "{request}" }
                input { r#type: "hidden", name: "advance_account", value: "{account}" }
                label { class: "nav-label", "Amount (USD)"
                    input { class: "nav-input", name: "advance_amount", inputmode: "decimal", required: true }
                }
                label { class: "nav-label", "Description"
                    input { class: "nav-input", name: "advance_description", maxlength: "500", required: true }
                }
                label {
                    input { class: "nav-checkbox", r#type: "checkbox", name: "confirm", value: "on", required: true }
                    " I reviewed the amount, description, and {state} trust destination."
                }
                button { class: "nav-btn", r#type: "submit", "Create advance draft" }
            }
        }
    }
}

/// The confirm step: the composed lines and total, then the one button that
/// writes across the provider boundary — and the way back that doesn't. The
/// draft is unsent, but this step says where the money will land before it
/// is created.
fn confirm_step(code: &str, csrf: &str, generate: &GenerateInvoiceView) -> Element {
    let destination = match generate.stripe_iolta {
        Some(true) => Some(PaidInto::trust(generate.trust_state.as_deref())),
        Some(false) if generate.resuming => Some(PaidInto::Operating),
        _ => None,
    };
    rsx! {
        p { class: "nav-muted",
            {if let Some(note) = generate.note.as_deref() {
                note
            } else if generate.stripe_iolta == Some(true) {
                "This creates an unsent Stripe draft. Nothing reaches the client until you send it."
            } else if generate.resuming {
                "This resumes the draft already approved for the Firm's Operating account."
            } else {
                "No trust account receives this matter's payments: link the state's IOLTA, or, by exception, approve the Firm's Operating account for earned work with a reason."
            }}
        }
        if !generate.open_invoices.is_empty() {
            div { class: "nav-alert", role: "note",
                p { strong { "A sent invoice is still open on this matter." }
                    " Check that nothing below is already on it, or it will be billed twice. Leave such expenses off, or void the open invoice and bill everything here."
                }
                ul { for invoice in generate.open_invoices.iter() { li { "{invoice}" } } }
            }
        }
        if let Some(account) = destination {
            PaidIntoPath { account, total: generate.total.clone() }
        }
        div { class: "nav-table-wrap",
            table { class: "nav-table matter-billing-generate-preview",
                thead {
                    tr {
                        th { scope: "col", "Line" }
                        th { scope: "col", "Amount" }
                    }
                }
                tbody {
                    for line in generate.lines.iter() {
                        tr {
                            td { "{line.description}"
                                if let Some(id) = line.expense {
                                    " "
                                    a { class: "nav-link", href: "{preview_href(code, generate.through, &held_ids(generate, Some(id), None))}", "Leave off" }
                                }
                            }
                            td { "{line.amount}" }
                        }
                    }
                    tr { class: "matter-billing-generate-total",
                        td { "Total" }
                        td { "{generate.total}" }
                    }
                }
            }
        }
        if !generate.held.is_empty() {
            p { class: "nav-muted", "Left off this invoice; they stay unbilled for the next one:" }
            ul {
                for line in generate.held.iter() {
                    li { "{line.description} · {line.amount} "
                        if let Some(id) = line.expense {
                            a { class: "nav-link", href: "{preview_href(code, generate.through, &held_ids(generate, None, Some(id)))}", "Put back" }
                        }
                    }
                }
            }
        }
        form {
            class: "lawyer-detail__inline-form",
            method: "post",
            action: "/app/projects/{code}/invoices",
            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
            input { r#type: "hidden", name: "confirm", value: "on" }
            // The fingerprint of the compose the attorney just reviewed: the
            // command re-verifies it before raising, so work logged or edited
            // since this page rendered re-opens the review.
            input { r#type: "hidden", name: "digest", value: "{generate.digest}" }
            if let Some(through) = generate.through {
                input { r#type: "hidden", name: "through", value: "{through}" }
            }
            if !generate.held.is_empty() {
                input { r#type: "hidden", name: "hold", value: "{held_ids(generate, None, None).iter().map(ToString::to_string).collect::<Vec<_>>().join(\",\")}" }
            }
            // A resumed draft's account is already fixed.
            if !generate.resuming && generate.stripe_iolta != Some(true) {
                {operating_reason(true)}
            } else if !generate.resuming && !generate.flat_fee {
                details { class: "matter-billing-operating",
                    summary { "Pay into Operating instead" }
                    p { class: "nav-muted", "For earned work only. A reason here sends this invoice to the Firm’s Operating account instead of the IOLTA above." }
                    {operating_reason(false)}
                }
            }
            button {
                class: "nav-btn matter-billing-raise-button",
                r#type: "submit",
                "Create Stripe draft"
            }
        }
        a { class: "nav-link", href: "/app/projects/{code}/billing", "Not now" }
    }
}

/// The reason a lawyer records to collect earned work into Operating.
fn operating_reason(required: bool) -> Element {
    rsx! {
        label { class: "nav-label", "Reason for paying into Operating"
            textarea { class: "nav-input", name: "operating_reason", rows: "2", maxlength: "1000", required }
        }
    }
}

/// The expenses held off the invoice, with one more left off or one put back.
fn held_ids(
    generate: &GenerateInvoiceView,
    leave_off: Option<uuid::Uuid>,
    put_back: Option<uuid::Uuid>,
) -> Vec<uuid::Uuid> {
    generate
        .held
        .iter()
        .filter_map(|line| line.expense)
        .filter(|id| Some(*id) != put_back)
        .chain(leave_off)
        .collect()
}

fn unbilled_expense_summary(expenses: &[ExpenseRow]) -> Element {
    let mut groups = std::collections::BTreeMap::new();
    for row in expenses
        .iter()
        .filter(|row| row.amount_status == "confirmed" && row.billing_status == "unbilled")
    {
        *groups
            .entry((&row.category, &row.currency))
            .or_insert(0i128) += i128::from(row.amount_cents);
    }
    if groups.is_empty() {
        return rsx! {};
    }
    // One overall figure per currency, so the lawyer sees what the next invoice would carry at a glance.
    let mut totals = std::collections::BTreeMap::new();
    for ((_, currency), total) in &groups {
        *totals.entry(*currency).or_insert(0i128) += total;
    }
    rsx! {
        h4 { "Confirmed, unbilled expenses" }
        dl {
            for ((category, currency), total) in groups {
                dt { "{category}" }
                dd { {crate::firm_expenses::format_expense(total, currency)} }
            }
            for (currency, total) in totals {
                dt { class: "matter-billing-unbilled-total", b { "Unbilled total" } }
                dd { class: "matter-billing-unbilled-total", b { {crate::firm_expenses::format_expense(total, currency)} } }
            }
        }
        p { class: "nav-muted", "Unbilled only: resolved and invoiced expenses are not counted." }
    }
}

/// The tab's rows, read once for the dashboard's server fn. The caller's
/// authorization seam has already run by the time this is called — every
/// read here is the matter's own.
#[cfg(feature = "server")]
#[cfg_attr(feature = "server", allow(clippy::too_many_lines))]
pub(crate) async fn read_billing(
    application_store: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    project: &store::projects::Project,
    viewer_person_id: Option<uuid::Uuid>,
    viewer: store::access::MatterViewer,
    role: store::persons::Role,
) -> Result<BillingReads, ServerFnError> {
    let project_id = project.id;
    let firm_admin = match viewer_person_id.filter(|_| project.firm_id.is_some()) {
        Some(person_id) => store::firms::admin_firm_ids(application_store, person_id)
            .await
            .is_ok_and(|firms| store::access::reviews_as_firm_admin(project, &firms)),
        None => false,
    };
    let entries = store::time_entries::list_for_project(pg, project_id)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    let pending = store::billing_annotations::pending(pg, project_id)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    let attorney_ids: Vec<uuid::Uuid> = entries
        .iter()
        .map(|row| row.attorney_id)
        .chain(pending.iter().map(|row| row.attorney_id))
        .collect();
    let names: std::collections::HashMap<uuid::Uuid, String> =
        store::persons::find_by_ids(application_store, &attorney_ids)
            .await
            .map_err(crate::lawyer_project_detail::server_error)?
            .into_iter()
            .map(|person| (person.id, person.name))
            .collect();
    let entry_rows = entries
        .iter()
        .map(|row| {
            let amount = row.billable.then(|| {
                crate::portal_project_detail::format_usd(store::time_entries::entry_amount_cents(
                    row.minutes,
                    row.rate_cents_per_hour,
                ))
            });
            TimeEntryRow {
                id: row.id.to_string(),
                attorney: names
                    .get(&row.attorney_id)
                    .cloned()
                    .unwrap_or_else(|| "—".to_string()),
                performed_on: row.performed_on.to_string(),
                minutes: row.minutes,
                description: row.description.clone(),
                activity: row.activity.clone(),
                editable: matches!(
                    row.billing_status,
                    store::time_entries::BillingStatus::Unbilled
                ) && viewer_person_id.is_some_and(|person_id| {
                    firm_admin
                        || (viewer.is_firm_side()
                            && (person_id == row.attorney_id
                                || role == store::persons::Role::Owner))
                }),
                billable: row.billable,
                amount,
                source: row.source.as_str().to_string(),
                billing_status: row.billing_status.as_str().to_string(),
            }
        })
        .collect();

    let invoice_rows = ledger_invoice_rows(application_store, project_id, project.firm_id).await?;

    let costs = store::project_costs::for_expense_review(pg, &[project_id], false)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    let expense_rows = costs
        .iter()
        .map(|row| ExpenseRow {
            id: Some(row.id),
            occurred_on: row.occurred_on.to_string(),
            payee: row.payee.clone(),
            description: row.description.clone(),
            category: row.category.label().into(),
            receipt_id: row.receipt_id,
            amount_cents: row.amount_cents,
            currency: row.currency.clone(),
            amount: crate::firm_expenses::format_expense(
                i128::from(row.amount_cents),
                &row.currency,
            ),
            amount_status: row.amount_status.clone(),
            unmatched: row.unmatched,
            billing_status: row.billing_status.clone(),
        })
        .collect();

    let today = chrono::Utc::now().date_naive();
    let rate_cents = match viewer_person_id {
        Some(person_id) => {
            store::attorney_rates::resolve_hourly_rate_cents(pg, person_id, project_id, today)
                .await
                .map_err(crate::lawyer_project_detail::server_error)?
        }
        None => None,
    };
    let hourly_rate =
        rate_cents.map(|rate| crate::portal_project_detail::format_usd(i64::from(rate)));
    let rate_history = match viewer_person_id {
        Some(person_id) => store::attorney_rates::rates_for_person(pg, person_id)
            .await
            .map_err(crate::lawyer_project_detail::server_error)?
            .into_iter()
            .filter(|rate| rate.project_id.is_none() || rate.project_id == Some(project_id))
            .map(|rate| RateHistoryRow {
                scope: if rate.project_id.is_some() {
                    "Matter override".to_owned()
                } else {
                    "Firm default".to_owned()
                },
                effective_on: rate.effective_on.to_string(),
                hourly_rate: crate::portal_project_detail::format_usd(i64::from(
                    rate.hourly_rate_cents,
                )),
            })
            .collect(),
        None => Vec::new(),
    };
    let flat_fee = store::attorney_rates::flat_fee_cents(pg, project_id)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?
        .map(crate::portal_project_detail::format_usd);

    let card = store::attorney_rates::matter_rates(pg, project_id, today)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    let principal = match (viewer_person_id, project.firm_id) {
        (Some(viewer), Some(firm_id)) => store::firm_principals::principal_firm_ids(viewer)
            .await
            .map_err(crate::lawyer_project_detail::server_error)?
            .contains(&firm_id),
        _ => false,
    };
    let edit_firm_default = match (principal, viewer_person_id) {
        (true, Some(viewer)) => store::attorney_rates::has_single_rate_firm(pg, viewer)
            .await
            .map_err(crate::lawyer_project_detail::server_error)?,
        _ => false,
    };
    let edit_team = principal
        || card
            .iter()
            .any(|row| row.is_lawyer_dri && Some(row.person_id) == viewer_person_id);
    let team = card.into_iter().map(team_rate_row).collect();
    let repository_url = project.repository_url.as_deref();
    let annotations = pending
        .into_iter()
        .map(|row| AnnotationRow {
            attorney_id: row.attorney_id,
            minutes: row.tenths * 6,
            id: row.id.to_string(),
            change_id: row.change_id,
            change_url: repository_url.and_then(|url| commit_url(url, &row.commit_id)),
            attorney: names
                .get(&row.attorney_id)
                .cloned()
                .unwrap_or_else(|| "Unknown timekeeper".to_owned()),
            hours: format!("{}.{}", row.tenths / 10, row.tenths % 10),
            date: row.performed_on.to_string(),
        })
        .collect();
    Ok(BillingReads {
        rate_cents,
        annotations,
        entry_rows,
        invoice_rows,
        expense_rows,
        fees: FeeStructureView {
            hourly_rate,
            rate_history,
            flat_fee,
            team,
            edit_team,
            edit_firm_default,
        },
    })
}

/// One rate-card row as the matter's rate list shows it.
#[cfg(feature = "server")]
fn team_rate_row(row: store::attorney_rates::MatterRate) -> TeamRateRow {
    let role = if row.is_lawyer_dri {
        "Lead attorney".to_owned()
    } else {
        let words = row.participation.replace('_', " ");
        let mut chars = words.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect())
            .unwrap_or_default()
    };
    let source = match (row.hourly_rate_cents, row.matter_override) {
        (None, _) => "No rate",
        (Some(_), true) => "Matter rate",
        (Some(_), false) => "Firm default",
    };
    TeamRateRow {
        person_id: row.person_id,
        name: row.name,
        role,
        hourly_rate: row
            .hourly_rate_cents
            .map(|cents| format!("{}.{:02}", cents / 100, cents % 100))
            .unwrap_or_default(),
        source: source.to_owned(),
    }
}

#[cfg(feature = "server")]
fn commit_url(repository: &str, commit_id: &str) -> Option<String> {
    if !matches!(commit_id.len(), 40 | 64)
        || !commit_id.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let mut url = url::Url::parse(repository).ok()?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return None;
    }
    let path = url.path().trim_end_matches('/').trim_end_matches(".git");
    url.set_path(&format!("{path}/commit/{commit_id}"));
    Some(url.to_string())
}

/// The Firm's trust routes, for naming an invoice's account. Invalid routes already refuse every trust invoice, so a
/// list that only names accounts still renders.
#[cfg(feature = "server")]
pub(crate) fn trust_routes(firm: Option<uuid::Uuid>) -> Vec<store::firm_secrets::TrustRoute> {
    firm.and_then(|firm| store::firm_secrets::firm_trust_routes(firm).ok())
        .unwrap_or_default()
}

/// Where this invoice was drafted to collect, naming its state from the Firm's trust `routes`. `None` for money recorded
/// outside Stripe.
#[cfg(feature = "server")]
pub(crate) fn paid_into(
    invoice: &store::matter_invoices::MatterInvoice,
    routes: &[store::firm_secrets::TrustRoute],
) -> Option<PaidInto> {
    let account = invoice.stripe_account_id.as_deref()?;
    let state = routes
        .iter()
        .find(|route| route.account == account)
        .map(|route| route.state.clone());
    match invoice.destination.as_deref() {
        Some("operating") => Some(PaidInto::Operating),
        Some("trust") => Some(PaidInto::Trust(state)),
        _ => state.map(|state| PaidInto::Trust(Some(state))),
    }
}

/// The Stripe dashboard page of an invoice, on the account that holds it: without the account, Stripe opens whichever
/// one the lawyer last used.
#[cfg(feature = "server")]
fn stripe_invoice_url(account: Option<&str>, id: &str) -> String {
    let account = account
        .map(|account| format!("{account}/"))
        .unwrap_or_default();
    format!("https://dashboard.stripe.com/{account}invoices/{id}")
}

/// The matter's invoices as the tab renders them, from the Matter Invoice
/// ledger.
#[cfg(feature = "server")]
pub(crate) async fn ledger_invoice_rows(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    firm: Option<uuid::Uuid>,
) -> Result<Vec<InvoiceRow>, ServerFnError> {
    use store::matter_invoices::{Source, Status};
    let routes = trust_routes(firm);
    let invoices = store::matter_invoices::for_projects(application_store, &[project_id])
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    Ok(invoices
        .iter()
        .map(|row| InvoiceRow {
            ledger_id: row.id.to_string(),
            stripe_account_bound: row.source == Source::Stripe && row.stripe_account_id.is_some(),
            stripe_url: row
                .external_id
                .as_ref()
                .filter(|_| row.source == Source::Stripe)
                .map(|id| stripe_invoice_url(row.stripe_account_id.as_deref(), id)),
            source: row.source.as_str().to_owned(),
            reference: row.reference.clone(),
            status: row.status.as_str().to_owned(),
            amount: crate::portal_project_detail::format_usd(row.reported_total_cents()),
            paid: crate::portal_project_detail::format_usd(row.reported_paid_cents()),
            balance: crate::portal_project_detail::format_usd(row.balance_due_cents()),
            replacement: row
                .replacement_state
                .as_ref()
                .map(|replacement| InvoiceReplacementView {
                    original_reference: replacement.original_reference.clone(),
                    original_total: crate::portal_project_detail::format_usd(
                        replacement.original_total_cents,
                    ),
                    carried: crate::portal_project_detail::format_usd(replacement.carried_cents),
                    approved: replacement.approved,
                }),
            issued_on: row
                .issued_on
                .map(|on| on.format("%Y-%m-%d").to_string())
                .unwrap_or_default(),
            settled: row.status == Status::Paid,
            paid_into: paid_into(row, &routes),
        })
        .collect())
}

/// The Billing tab's assembled rows and fee structures.
#[cfg(feature = "server")]
pub(crate) struct BillingReads {
    /// The reader's hourly rate on this matter today, in cents, for the new-entry drawer's amount.
    pub rate_cents: Option<i32>,
    pub annotations: Vec<AnnotationRow>,
    pub entry_rows: Vec<TimeEntryRow>,
    pub invoice_rows: Vec<InvoiceRow>,
    pub expense_rows: Vec<ExpenseRow>,
    pub fees: FeeStructureView,
}

/// The calling attorney's open Timer, as the header widget renders it. A
/// timer on this matter offers stop and discard; one on another matter
/// renders as a link to that matter's Billing tab — the doors are
/// matter-scoped, so the capture happens there.
#[cfg(feature = "server")]
pub(crate) async fn read_timer(
    application_store: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    person_id: uuid::Uuid,
    project_id: uuid::Uuid,
) -> Result<Option<TimerView>, ServerFnError> {
    let running = store::timers::running_for_person(pg, person_id)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    let Some(timer) = running else {
        return Ok(None);
    };
    let now = chrono::Utc::now();
    let on_this_matter = timer.project_id == project_id;
    let (other_matter_code, other_matter_name) = if on_this_matter {
        (None, None)
    } else {
        match store::projects::find_by_id(application_store, timer.project_id).await {
            Ok(Some(other)) => (Some(other.code), Some(other.name)),
            // A timer whose matter has left the store still shows its clock;
            // only the link names nothing.
            _ => (None, None),
        }
    };
    Ok(Some(TimerView {
        // The stopwatch shows real elapsed seconds — a newly started timer
        // must not open at 0:01:00. Billing minutes stay a capture-time
        // computation (the store's, never the wire's).
        elapsed: format_elapsed((now - timer.started_at).num_seconds()),
        note: timer.note,
        on_this_matter,
        other_matter_code,
        other_matter_name,
    }))
}

/// The generate-invoice action's state, composed from the same store reads
/// and the same fee rules the generation command runs
/// (`portal::project_billing_api`) — the same unbilled sets, the same
/// pending-batch resume, the same refusals. A preview that drifted from the
/// command would show one invoice and raise another, so this reads nothing
/// the command does not.
#[cfg(feature = "server")]
#[cfg_attr(feature = "server", allow(clippy::too_many_lines))]
pub(crate) async fn read_generate(
    application_store: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    project: &store::projects::Project,
    through: Option<chrono::NaiveDate>,
    hold: &[uuid::Uuid],
) -> Result<GenerateInvoiceView, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use store::firm_secrets;
    let project_id = project.id;
    let Some(firm) = project.firm_id else {
        return Ok(GenerateInvoiceView {
            note: Some("Stripe billing needs the matter's Firm.".into()),
            ..Default::default()
        });
    };
    let pending = store::billing_batches::pending_for_project(pg, project_id)
        .await
        .map_err(server_error)?;
    // A pending batch resumes its frozen lines and destination.
    if let Some(batch) = pending {
        let route = firm_secrets::stripe_trust_route(application_store, project)
            .await
            .map_err(server_error)?;
        let operating = batch.destination_approval_id.is_some();
        if batch.stripe_account_id.is_none()
            || (!operating && !firm_secrets::stripe_batch_matches_route(&batch, route.as_ref()))
        {
            return Ok(GenerateInvoiceView {
                note: Some(
                    "Review the existing draft and its payment destination before collection."
                        .into(),
                ),
                ..Default::default()
            });
        }
        let kind = route.as_ref().filter(|_| !operating).map_or(
            firm_secrets::IntegrationSecretKind::StripeOperatingAppKey,
            firm_secrets::TrustRoute::credential_kind,
        );
        if !firm_secrets::stripe_credential_configured(application_store, firm, kind)
            .await
            .map_err(server_error)?
        {
            return Ok(GenerateInvoiceView {
                note: Some("Configure the Firm credential for the selected Stripe account before creating a draft.".into()),
                ..Default::default()
            });
        }
        let mut lines = Vec::new();
        if let serde_json::Value::Array(items) = &batch.line_items {
            for item in items {
                lines.push(PreviewLine {
                    description: item
                        .get("description")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    amount: crate::portal_project_detail::format_usd(
                        item.get("unit_amount_cents")
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0),
                    ),
                    expense: None,
                });
            }
        }
        return Ok(GenerateInvoiceView {
            ready: true,
            resuming: true,
            through: None,
            flat_fee: batch.flat_fee_cents.is_some(),
            total: crate::portal_project_detail::format_usd(batch.total_cents),
            lines,
            note: None,
            // A pending batch is frozen: its lines and total are what the
            // next raise sends, so there is nothing fresh to fingerprint.
            digest: String::new(),
            stripe_iolta: Some(batch.stripe_iolta),
            trust_state: batch.trust_state,
            advance: None,
            ..GenerateInvoiceView::default()
        });
    }

    let state_route = firm_secrets::stripe_state_route(application_store, project)
        .await
        .map_err(server_error)?;
    let advance = match state_route {
        Some(route)
            if firm_secrets::stripe_credential_configured(
                application_store,
                firm,
                route.credential_kind(),
            )
            .await
            .map_err(server_error)? =>
        {
            Some(AdvanceDepositView {
                request_id: uuid::Uuid::new_v4(),
                account: route.account,
                state: route.state,
            })
        }
        _ => None,
    };
    let costs_only =
        store::billing_batches::costs_only(pg, project_id, chrono::Utc::now().date_naive())
            .await
            .map_err(server_error)?;
    let entries = store::time_entries::unbilled_billable(pg, project_id)
        .await
        .map_err(server_error)?;
    let unbilled_costs = store::project_costs::list_for_project(pg, project_id)
        .await
        .map_err(server_error)?
        .into_iter()
        .filter(|cost| cost.amount_status == "confirmed" && cost.billing_status == "unbilled")
        .collect::<Vec<_>>();
    let agreed_fee_cents = store::attorney_rates::flat_fee_cents(pg, project_id)
        .await
        .map_err(server_error)?;
    let agreed_fee_cents = agreed_fee_cents.filter(|_| !costs_only);
    let entries = if costs_only { Vec::new() } else { entries };
    let billed_fee_cents = store::billing_batches::flat_fee_billed_cents(pg, project_id)
        .await
        .map_err(server_error)?;
    let flat_fee_cents =
        agreed_fee_cents.and_then(|fee| (fee > billed_fee_cents).then_some(fee - billed_fee_cents));
    let mut entries = entries;
    let mut unbilled_costs = unbilled_costs;
    if let Some(through) = through {
        if through > chrono::Utc::now().date_naive() || agreed_fee_cents.is_some() {
            return Ok(GenerateInvoiceView {
                note: Some("Choose a date through today for hourly work or expenses.".into()),
                ..Default::default()
            });
        }
        entries.retain(|entry| entry.performed_on <= through);
        unbilled_costs.retain(|cost| cost.occurred_on <= through);
    }
    // The lawyer chooses which expenses go on this invoice (Waleed, 2026-12-07); the rest wait for the next one.
    let left_off: Vec<PreviewLine> = unbilled_costs
        .iter()
        .filter(|cost| hold.contains(&cost.id))
        .map(|cost| PreviewLine {
            description: format!("{} — {}", cost.description, cost.payee),
            amount: crate::portal_project_detail::format_usd(cost.amount_cents),
            expense: Some(cost.id),
        })
        .collect();
    unbilled_costs.retain(|cost| !hold.contains(&cost.id));
    let fee_billed = agreed_fee_cents.is_some() && flat_fee_cents.is_none();

    // Mirror the command's rule refusals as a not-ready action with the
    // sentence that says why — the button would only refuse.
    if fee_billed && unbilled_costs.is_empty() {
        return Ok(GenerateInvoiceView {
            note: Some(
                "The matter's agreed flat fee has already been billed; only new expenses bill \
                 independently of it."
                    .to_string(),
            ),
            advance,
            ..GenerateInvoiceView::default()
        });
    }
    let today = chrono::Utc::now().date_naive();
    if let Some(cost) = unbilled_costs.iter().find(|cost| cost.occurred_on > today) {
        return Ok(GenerateInvoiceView {
            note: Some(format!(
                "The {} expense from {} is dated after today — resolve its date before invoicing.",
                cost.description, cost.occurred_on
            )),
            advance,
            ..GenerateInvoiceView::default()
        });
    }

    // Under a consumed fee agreement the matter's time is covered by the
    // fee — the command empties the entries exactly here, so a cost-only
    // batch is what the preview must show. Billing covered time at hourly
    // rates would charge the client twice for the same agreement.
    let entries = if fee_billed { Vec::new() } else { entries };

    // The compose, in the command's own order and wording: the fee as one
    // line covering the time when agreed; otherwise one line per time entry
    // at its snapshot rate; expenses always itemized — and never in a
    // currency the invoice cannot bill, which the command refuses whole.
    for cost in &unbilled_costs {
        if cost.currency != store::billing_batches::INVOICE_CURRENCY {
            return Ok(GenerateInvoiceView {
                note: Some(format!(
                    "An unbilled expense is in {}; matter invoices are raised in USD.",
                    cost.currency
                )),
                advance,
                ..GenerateInvoiceView::default()
            });
        }
    }
    let firm_secrets::InvoiceTrustRoute {
        route,
        requires_california,
    } = firm_secrets::stripe_invoice_trust_route(
        application_store,
        project,
        !unbilled_costs.is_empty(),
    )
    .await
    .map_err(server_error)?;
    let kind = route.as_ref().map_or(
        firm_secrets::IntegrationSecretKind::StripeOperatingAppKey,
        firm_secrets::TrustRoute::credential_kind,
    );
    if !firm_secrets::stripe_credential_configured(application_store, firm, kind)
        .await
        .map_err(server_error)?
    {
        let message = if requires_california {
            firm_secrets::CALIFORNIA_IOLTA_REQUIRED
        } else {
            "Configure the Firm credential for the selected Stripe account before creating a draft."
        };
        return Ok(GenerateInvoiceView {
            note: Some(message.into()),
            ..Default::default()
        });
    }
    let note = (requires_california && route.is_none())
        .then(|| firm_secrets::CALIFORNIA_IOLTA_REQUIRED.to_owned());
    let digest = store::billing_batches::invoice_destination_digest(
        store::billing_batches::preview_digest(&entries, &unbilled_costs, flat_fee_cents),
        Some(route.is_some()),
        Some(firm),
    );
    let digest = match &route {
        Some(route) => route.bind_preview(&digest),
        None => digest,
    };
    let mut lines = Vec::new();
    let mut total_cents: i64 = 0;
    if let Some(fee_cents) = flat_fee_cents {
        lines.push(PreviewLine {
            description: "Flat fee — legal services per the fee agreement".to_string(),
            amount: crate::portal_project_detail::format_usd(fee_cents),
            expense: None,
        });
        total_cents += fee_cents;
    } else {
        for entry in &entries {
            let cents =
                store::time_entries::entry_amount_cents(entry.minutes, entry.rate_cents_per_hour);
            lines.push(PreviewLine {
                description: format!("{} — {}", entry.description, entry.performed_on),
                amount: crate::portal_project_detail::format_usd(cents),
                expense: None,
            });
            total_cents += cents;
        }
    }
    for cost in &unbilled_costs {
        lines.push(PreviewLine {
            description: format!("{} — {}", cost.description, cost.payee),
            amount: crate::portal_project_detail::format_usd(cost.amount_cents),
            expense: Some(cost.id),
        });
        total_cents += cost.amount_cents;
    }
    // A sent invoice still open may already carry some of this work (Waleed, 2026-12-07: seven Taheri expenses were
    // on a sent invoice but not linked to it, so the preview would have billed them twice).
    let open_invoices = store::matter_invoices::for_projects(application_store, &[project_id])
        .await
        .map_err(server_error)?
        .into_iter()
        .filter(|invoice| invoice.status == store::matter_invoices::Status::Sent)
        .map(|invoice| {
            format!(
                "{} ({}, {} due)",
                invoice.reference,
                crate::portal_project_detail::format_usd(invoice.reported_total_cents()),
                crate::portal_project_detail::format_usd(
                    invoice
                        .amount_cents
                        .saturating_sub(invoice.amount_paid_cents)
                ),
            )
        })
        .collect();

    Ok(GenerateInvoiceView {
        ready: !lines.is_empty() && total_cents != 0,
        through,
        lines,
        total: crate::portal_project_detail::format_usd(total_cents),
        resuming: false,
        flat_fee: flat_fee_cents.is_some(),
        note,
        digest,
        stripe_iolta: Some(route.is_some()),
        trust_state: route.map(|route| route.state),
        advance,
        held: left_off,
        open_invoices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matter_expense_summary_totals_only_confirmed_unbilled_costs() {
        let expenses = [
            ("confirmed", "unbilled", 1200),
            ("confirmed", "unbilled", 150),
            ("estimated", "unbilled", 5000),
            ("confirmed", "reserved", 7000),
        ]
        .map(|(amount_status, billing_status, amount_cents)| ExpenseRow {
            category: "Court filing fee".into(),
            currency: "USD".into(),
            amount_status: amount_status.into(),
            billing_status: billing_status.into(),
            amount_cents,
            ..ExpenseRow::default()
        });
        let html = dioxus_ssr::render_element(unbilled_expense_summary(&expenses));
        assert!(html.contains("Court filing fee"));
        assert!(html.contains("$13.50"));
        assert!(!html.contains("$63.50"));
        // The overall figure counts only what is unbilled, and says so.
        assert!(html.contains("Unbilled total"));
        assert!(html.contains("resolved and invoiced expenses are not counted"));
    }

    #[test]
    fn confirmed_unbilled_expenses_offer_only_issued_stripe_invoices() {
        let eligible = uuid::Uuid::from_u128(41);
        let estimated = uuid::Uuid::from_u128(42);
        let expenses = [(eligible, "confirmed"), (estimated, "estimated")]
            .map(|(id, status)| ExpenseRow {
                id: Some(id),
                amount_status: status.into(),
                billing_status: "unbilled".into(),
                ..Default::default()
            })
            .to_vec();
        let invoices = [("issued", "sent"), ("draft", "draft")]
            .map(|(id, status)| InvoiceRow {
                ledger_id: id.into(),
                source: "stripe".into(),
                status: status.into(),
                ..Default::default()
            })
            .to_vec();
        let html = dioxus_ssr::render_element(rsx! {
            BillingTab {
                code: "acme".to_owned(), csrf: "token".to_owned(), timer: None,
                entries: Vec::new(), fees: FeeStructureView::default(), invoices, expenses,
                trust: TrustView::default(), generate: GenerateInvoiceView::default(),
                today: "2026-11-04".to_owned(),
            }
        });
        assert!(html.contains(&format!("/costs/{eligible}/invoice")));
        assert!(!html.contains(&format!("/costs/{estimated}/invoice")));
        assert!(html.contains("value=\"issued\""));
        assert!(!html.contains("value=\"draft\""));
    }

    #[test]
    fn elapsed_renders_as_a_stopwatch() {
        assert_eq!(format_elapsed(0), "0:00:00");
        assert_eq!(format_elapsed(59), "0:00:59");
        assert_eq!(format_elapsed(60), "0:01:00");
        assert_eq!(format_elapsed(3661), "1:01:01");
        // Clock skew is clamped, never negative.
        assert_eq!(format_elapsed(-5), "0:00:00");
    }

    #[test]
    fn billing_status_words_map_to_labels_and_tones() {
        assert_eq!(status_label("unbilled"), "Unbilled");
        assert_eq!(status_label("reserved"), "Reserved");
        assert_eq!(status_label("invoiced"), "Invoiced");
        assert_eq!(status_label("written_off"), "Written off");
        assert_eq!(status_tone("unbilled"), BadgeTone::Next);
        assert_eq!(status_tone("reserved"), BadgeTone::Review);
        assert_eq!(status_tone("invoiced"), BadgeTone::Ready);
        assert_eq!(status_tone("written_off"), BadgeTone::Blocked);
    }

    #[test]
    fn expense_words_map_to_labels_and_tones() {
        assert_eq!(expense_amount_label("estimated"), "Estimated");
        assert_eq!(expense_amount_label("confirmed"), "Confirmed");
        assert_eq!(expense_billing_label("unbilled"), "Unbilled");
        assert_eq!(expense_billing_label("resolved"), "Resolved");
        assert_eq!(expense_amount_tone("confirmed"), BadgeTone::Source);
        assert_eq!(expense_billing_tone("invoiced"), BadgeTone::Ready);
    }

    #[test]
    fn the_timer_widget_shows_the_elapsed_time_with_native_stop_and_discard_forms() {
        let timer = TimerView {
            elapsed: "0:00:12".to_string(),
            note: Some("Drafting the motion".to_string()),
            on_this_matter: true,
            other_matter_code: None,
            other_matter_name: None,
        };
        let html = dioxus_ssr::render_element(rsx! {
            MatterTimer {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                timer: timer.clone(),
            }
        });
        assert!(html.contains("0:00:12"), "missing [0:00:12]");
        // The stop door captures the entry; the discard door records nothing.
        assert!(
            html.contains("/app/projects/acme/timer/stop"),
            "missing [/app/projects/acme/timer/stop]"
        );
        assert!(
            html.contains("/app/projects/acme/timer/discard"),
            "missing [/app/projects/acme/timer/discard]"
        );
        // The note pre-fills the capture description — editable, since the
        // stop's submit is what creates the entry.
        assert!(
            html.contains("Drafting the motion"),
            "missing [Drafting the motion]"
        );
        assert!(
            html.contains("name=\"description\""),
            "missing [name=\"description\"]"
        );
        // The billable choice rides the same submit, checked by default.
        assert!(
            html.contains("name=\"billable\""),
            "missing [name=\"billable\"]"
        );
        assert!(html.contains("checked"), "missing [checked]");
    }

    #[test]
    fn a_timer_on_another_matter_links_there_instead_of_offering_the_doors() {
        let timer = TimerView {
            elapsed: "0:04:00".to_string(),
            note: None,
            on_this_matter: false,
            other_matter_code: Some("other".to_string()),
            other_matter_name: Some("Other Matter".to_string()),
        };
        let html = dioxus_ssr::render_element(rsx! {
            MatterTimer {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                timer,
            }
        });
        assert!(
            html.contains("/app/projects/other/billing"),
            "missing [/app/projects/other/billing]"
        );
        assert!(
            !html.contains("/app/projects/acme/timer/stop"),
            "unexpectedly present: [/app/projects/acme/timer/stop]"
        );
        assert!(
            !html.contains("/app/projects/acme/timer/discard"),
            "unexpectedly present: [/app/projects/acme/timer/discard]"
        );
    }

    fn ssr_billing(entries: Vec<TimeEntryRow>, invoices: Vec<InvoiceRow>) -> String {
        ssr_billing_fees(
            entries,
            invoices,
            Some("$250.00"),
            GenerateInvoiceView::default(),
            false,
        )
    }

    fn ssr_billing_with(
        entries: Vec<TimeEntryRow>,
        invoices: Vec<InvoiceRow>,
        generate: GenerateInvoiceView,
        confirming: bool,
    ) -> String {
        ssr_billing_fees(entries, invoices, Some("$250.00"), generate, confirming)
    }

    /// `hourly_rate: None` renders the no-rate fee copy — the empty-sections
    /// contract needs a matter with no fee structure on file at all.
    fn ssr_billing_fees(
        entries: Vec<TimeEntryRow>,
        invoices: Vec<InvoiceRow>,
        hourly_rate: Option<&str>,
        generate: GenerateInvoiceView,
        confirming: bool,
    ) -> String {
        dioxus_ssr::render_element(rsx! {
            BillingTab {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                confirming,
                timer: None,
                entries,
                fees: FeeStructureView {
                    hourly_rate: hourly_rate.map(String::from),
                    rate_history: Vec::new(),
                    flat_fee: None,
                    team: Vec::new(),
                    edit_team: false,
                    edit_firm_default: false,
                },
                invoices,
                expenses: Vec::new(),
                trust: TrustView::default(),
                generate,
                today: "2026-11-04".to_string(),
            }
        })
    }

    #[test]
    fn plan_time_review_offers_the_matching_claims_for_explicit_selection() {
        let id = uuid::Uuid::from_u128(11);
        let other = uuid::Uuid::from_u128(12);
        let stale = uuid::Uuid::from_u128(13);
        let claims = vec![
            (id, "2026-11-03"),
            (other, "2026-11-03"),
            (stale, "2026-11-02"),
        ]
        .into_iter()
        .map(|(id, date)| PlanClaimRow {
            id,
            plan: "Synthetic Plan".into(),
            case_number: "SYNTHETIC".into(),
            benefit: format!("Synthetic service {id}"),
            service_date: date.into(),
            minutes: Some(18),
            covered_minutes: Some(240),
            annotation_price: Some("Verified terms".into()),
            status: "Completed".into(),
            projected: None,
            filed: None,
            outstanding: None,
            received: String::new(),
            time_entry_ids: Vec::new(),
        })
        .collect::<Vec<_>>();
        let annotations = vec![AnnotationRow {
            attorney_id: uuid::Uuid::nil(),
            id: "synthetic".into(),
            change_id: "synthetic-change".into(),
            change_url: None,
            attorney: "Synthetic Lawyer".into(),
            hours: "0.3".into(),
            date: "2026-11-03".into(),
            minutes: 18,
        }];
        let html = dioxus_ssr::render_element(rsx! {
            BillingTab {
                code: "acme".to_owned(), csrf: "synthetic".to_owned(), timer: None,
                entries: Vec::new(), claims, annotations,
                legal_plan: Some(LegalPlanView {
                    label: "Synthetic Plan · case SP-1".to_owned(),
                    rates: vec![
                        "Verified for this matter: plan rate $90.00/hr".to_owned(),
                        "Demand letter (letter, NY): plan pays $150.00 · beyond the benefit $200.00/hr · since 2026-01-01".to_owned(),
                    ],
                }),
                fees: FeeStructureView::default(), invoices: Vec::new(), expenses: Vec::new(),
                trust: TrustView::default(), generate: GenerateInvoiceView::default(),
                today: "2026-11-04".to_owned(),
            }
        });
        assert!(html.contains("Approve to claim"));
        assert!(html.contains(&format!("value=\"{id}\"")));
        assert!(html.contains(&format!("value=\"{other}\"")));
        assert!(!html.contains(&format!("value=\"{stale}\"")));
        assert!(html.contains("18 of 240 used"));
        assert!(!html.contains("No hourly rate is on file"));
        assert!(html
            .contains("Billed through a Legal Plan: <strong>Synthetic Plan · case SP-1</strong>"));
        assert!(!html.contains("No Legal Plan"));
    }

    #[test]
    fn a_matter_without_a_legal_plan_says_so() {
        let html = ssr_billing_fees(
            Vec::new(),
            Vec::new(),
            Some("$300.00"),
            GenerateInvoiceView::default(),
            false,
        );
        assert!(html.contains("No Legal Plan"));
        assert!(!html.contains("Billed through a Legal Plan"));
        assert!(!html.contains("matter-billing-plan-rates"));
    }

    #[test]
    fn plan_rates_read_as_money_lines() {
        use store::legal_plans::{PlanBenefitTerms, PlanCapShape};
        let terms = PlanBenefitTerms {
            cap_shape: PlanCapShape::HourlyCap,
            cap_cents: None,
            cap_minutes: Some(240),
            contested_cap_cents: None,
            plan_rate_cents_per_hour: Some(9_000),
            paralegal_rate_cents_per_hour: Some(4_500),
            member_rate_cents_per_hour: None,
        };
        assert_eq!(
            terms_line(&terms),
            "Verified for this matter: hourly cap · cap 240 min · plan rate $90.00/hr · paralegal $45.00/hr"
        );
        assert_eq!(
            fee_line("Demand letter", "letter", "ny", 15_000, Some(20_000), None, "2026-01-01"),
            "Demand letter (letter, NY): plan pays $150.00 · beyond the benefit $200.00/hr · since 2026-01-01"
        );
    }

    #[test]
    fn the_tab_renders_entries_with_statuses_and_unpriced_non_billable_work() {
        let entries = vec![
            TimeEntryRow {
                id: "e1".to_string(),
                attorney: "A. Rivera".to_string(),
                performed_on: "2026-11-03".to_string(),
                minutes: 90,
                description: "Drafted the motion to compel & compared <draft>".to_string(),
                activity: Some("Drafting".into()),
                editable: true,
                billable: true,
                amount: Some("$375.00".to_string()),
                source: "timer".to_string(),
                billing_status: "unbilled".to_string(),
            },
            TimeEntryRow {
                id: "e2".to_string(),
                attorney: "N. Shook".to_string(),
                performed_on: "2026-11-02".to_string(),
                minutes: 30,
                description: "Client call".to_string(),
                activity: None,
                editable: false,
                billable: false,
                amount: None,
                source: "manual".to_string(),
                billing_status: "written_off".to_string(),
            },
        ];
        let html = ssr_billing(entries, Vec::new());
        assert!(
            html.contains("Drafted the motion to compel"),
            "missing [Drafted the motion to compel]"
        );
        assert!(html.contains("$375.00"), "missing [$375.00]");
        assert!(
            html.contains(r#"<th scope="col">Hours</th>"#) && html.contains("<td>1.5</td>"),
            "time reads in hours, as on Billing"
        );
        assert!(html.contains("Unbilled"), "missing [Unbilled]");
        // Non-billable work renders unpriced, not $0.
        assert!(html.contains("Written off"), "missing [Written off]");
        assert!(html.contains("—"), "missing [—]");
        assert!(html.contains(r#"command="show-modal" commandfor="entry-edit-e1""#));
        assert!(!html.contains("entry-edit-e2"));
        assert!(html.contains(r#"action="/app/portal/time-entries/e1""#));
        assert!(html.contains(r#"name="return_to" value="/app/projects/acme/billing""#));
        let (_, drawer) = html
            .split_once(r#"id="entry-edit-e1-form""#)
            .expect("time entry edit form");
        let (edit_form, footer) = drawer.split_once("</form>").expect("closed edit form");
        assert!(!edit_form.contains("/time-entries/e1/delete"));
        assert!(footer.contains(r#"action="/app/portal/time-entries/e1/delete""#));
        let activity = html
            .split('<')
            .find(|tag| tag.starts_with("input ") && tag.contains(r#"id="entry-edit-e1-act""#))
            .expect("activity input");
        assert!(activity.contains(r#"value="Drafting""#));
        assert!(html.contains(">Drafted the motion to compel &amp; compared &lt;draft></textarea>"));
        assert!(html.contains("Timer"), "missing [Timer]");
        assert!(html.contains("Manual"), "missing [Manual]");
        assert!(
            !html.contains("name=\"minutes\""),
            "time is logged in tenths through the Billing drawer, not minutes"
        );
    }

    /// The log form opens on today's date, and an unbilled entry's status cell holds only its badge: linking
    /// it to an issued invoice is its own column, one line of control, not a stack inside the status.
    #[test]
    fn the_log_form_opens_on_today_and_linking_time_has_its_own_column() {
        let entries = vec![TimeEntryRow {
            id: "e1".to_string(),
            attorney: "A. Rivera".to_string(),
            performed_on: "2026-11-03".to_string(),
            minutes: 90,
            description: "Drafted the motion to compel".to_string(),
            activity: None,
            editable: true,
            billable: true,
            amount: Some("$375.00".to_string()),
            source: "timer".to_string(),
            billing_status: "unbilled".to_string(),
        }];
        let invoices = vec![InvoiceRow {
            ledger_id: "ledger-1".into(),
            reference: "INV-123".into(),
            source: "stripe".into(),
            status: "sent".into(),
            ..Default::default()
        }];
        let html = ssr_billing(entries, invoices);
        assert!(
            !html.contains("{today}"),
            "the date field shows a placeholder"
        );
        assert!(
            html.contains("Nov 3, 2026"),
            "the entry's date reads as a date"
        );
        assert!(
            html.contains(r#"<th scope="col">Invoice</th>"#),
            "linking time has its own Invoice column"
        );
        let status = html.find("Unbilled").expect("status badge");
        let cell_end = status + html[status..].find("</td>").expect("status cell closes");
        let link = html.find("Link time").expect("link control");
        assert!(
            cell_end < link,
            "the link control sits outside the status cell"
        );
    }

    /// Time on a matter is logged the way the Billing dashboard logs it: the same drawer, in tenths of an hour,
    /// with this matter already chosen and the save returning here. No minutes field.
    #[test]
    fn the_matter_adds_expenses_with_the_billing_expense_drawer() {
        let expense = crate::billing_expenses::ExpenseForm {
            csrf: "token".into(),
            key: uuid::Uuid::nil(),
            day: chrono::NaiveDate::from_ymd_opt(2026, 11, 4).expect("date"),
            matters: vec![crate::billing_entry::EntryMatter {
                code: "acme".into(),
                name: "Acme v. Roadrunner".into(),
                rate_cents: None,
                priceable: false,
            }],
            return_to: "/app/projects/acme/billing".into(),
            receipt: None,
            pending: Vec::new(),
        };
        let html = dioxus_ssr::render_element(rsx! {
            BillingTab {
                code: "acme".to_owned(), csrf: "token".to_owned(), timer: None, entries: Vec::new(),
                fees: FeeStructureView::default(), invoices: Vec::new(), expenses: Vec::new(),
                trust: TrustView::default(), generate: GenerateInvoiceView::default(),
                today: "2026-11-04".to_owned(), expense: Some(expense),
            }
        });
        let section = &html[html
            .find("matter-billing-expenses")
            .expect("expenses section")..];
        assert!(section.contains("data-new-expense"), "{section}");
        assert!(section.contains(r#"id="expense-new""#), "{section}");
        assert!(
            section.contains(r#"<option value="acme" selected"#),
            "{section}"
        );
        assert!(
            section.contains(r#"name="return_to" value="/app/projects/acme/billing""#),
            "{section}"
        );
        assert!(
            section.contains("No expenses on this matter yet"),
            "{section}"
        );
    }

    #[test]
    fn the_matter_logs_time_with_the_billing_dashboards_drawer() {
        let entry = crate::billing_entry::EntryForm {
            csrf: "token".into(),
            name: "Olive Owner".into(),
            day: chrono::NaiveDate::from_ymd_opt(2026, 11, 4).expect("date"),
            row_ids: vec![uuid::Uuid::nil(); 11],
            matters: vec![crate::billing_entry::EntryMatter {
                code: "acme".into(),
                name: "Acme v. Roadrunner".into(),
                rate_cents: Some(25_000),
                priceable: false,
            }],
            return_to: "/app/projects/acme/billing".into(),
        };
        let html = dioxus_ssr::render_element(rsx! {
            BillingTab {
                code: "acme".to_owned(), csrf: "token".to_owned(), timer: None, entries: Vec::new(),
                fees: FeeStructureView::default(), invoices: Vec::new(), expenses: Vec::new(),
                trust: TrustView::default(), generate: GenerateInvoiceView::default(),
                today: "2026-11-04".to_owned(), entry: Some(entry),
            }
        });
        assert!(html.contains("data-new-entry"), "missing [data-new-entry]");
        assert!(
            html.contains(r#"id="f-hours""#) && html.contains("Tenths of an hour"),
            "missing the hours field"
        );
        assert!(
            html.contains(r#"<option value="acme" data-rate="25000" selected"#),
            "the matter is chosen"
        );
        assert!(
            html.contains(r#"name="return_to" value="/app/projects/acme/billing""#),
            "missing the return_to field"
        );
        assert!(!html.contains(r#"name="minutes""#), "no minutes field");
    }

    #[test]
    fn a_stripe_invoice_links_to_stripe_and_a_check_does_not() {
        let invoices = vec![
            InvoiceRow {
                reference: "INV-123".into(),
                stripe_url: Some("https://dashboard.stripe.com/invoices/in_test".into()),
                paid_into: Some(PaidInto::trust(Some("WA"))),
                source: "stripe".into(),
                amount: "$400.00".into(),
                paid: "$100.00".into(),
                balance: "$300.00".into(),
                status: "sent".into(),
                ..Default::default()
            },
            InvoiceRow {
                reference: "Check 1001".into(),
                source: "check".into(),
                amount: "$50.00".into(),
                status: "paid".into(),
                ..Default::default()
            },
        ];
        let html = ssr_billing(Vec::new(), invoices);
        assert!(html.contains("$400.00"), "missing [$400.00]");
        assert!(html.contains("$100.00"), "missing payment");
        assert!(html.contains("$300.00"), "missing ledger balance");
        assert!(html.contains("https://dashboard.stripe.com/invoices/in_test"));
        assert!(
            html.contains("Washington IOLTA"),
            "the row names its account"
        );
        assert!(html.contains("Check 1001"));
        // The row shows its number once; the drawer it opens carries it too.
        assert_eq!(html.matches(">INV-123<").count(), 1);
        assert_eq!(html.matches("data-facts").count(), 2);
        assert_eq!(
            html.matches(r#"data-href="https://dashboard.stripe.com/invoices/in_test""#)
                .count(),
            1
        );
    }

    #[test]
    fn empty_sections_explain_themselves_rather_than_blank() {
        let html = ssr_billing_fees(
            Vec::new(),
            Vec::new(),
            None,
            GenerateInvoiceView::default(),
            false,
        );
        assert!(
            html.contains("No time logged on this matter yet"),
            "missing [No time logged on this matter yet]"
        );
        assert!(
            html.contains("Nothing billed yet"),
            "missing [Nothing billed yet]"
        );
        assert!(
            html.contains("No expenses on this matter yet"),
            "missing [No expenses on this matter yet]"
        );
        // The fee copy covers both absences.
        assert!(
            html.contains("No hourly rate is on file for you on this matter"),
            "missing [No hourly rate is on file for you on this matter]"
        );
        assert!(
            html.contains("No flat fee is recorded"),
            "missing [No flat fee is recorded]"
        );
        // A matter with no trust postings says nothing about trust.
        assert!(
            !html.contains("Client trust"),
            "unexpectedly present: [Client trust]"
        );
    }

    #[test]
    fn a_pending_replacement_displays_its_review_and_hides_send() {
        let html = ssr_billing(
            Vec::new(),
            vec![InvoiceRow {
                reference: "Replacement".into(),
                status: "draft".into(),
                stripe_account_bound: true,
                balance: "$75.00".into(),
                replacement: Some(InvoiceReplacementView {
                    original_reference: "Original invoice".into(),
                    original_total: "$100.00".into(),
                    carried: "$25.00".into(),
                    approved: false,
                }),
                ..InvoiceRow::default()
            }],
        );
        assert!(html.contains("Original invoice"));
        assert!(html.contains("Payments carried: $25.00"));
        assert!(html.contains("Replacement balance: $75.00"));
        assert!(!html.contains("Send reviewed draft"));
    }

    #[test]
    fn finances_shows_cleared_journal_activity_with_invoice_balances() {
        use crate::portal_project_detail::ClearedTrustView;

        let html = dioxus_ssr::render_element(rsx! {
            BillingTab {
                code: "acme".to_owned(),
                csrf: "token".to_owned(),
                timer: None,
                entries: Vec::new(),
                fees: FeeStructureView::default(),
                invoices: vec![InvoiceRow {
                    reference: "Synthetic invoice".to_owned(),
                    balance: "$375.00".to_owned(),
                    ..InvoiceRow::default()
                }],
                expenses: Vec::new(),
                trust: TrustView {
                    journal_activity: Some(ClearedTrustView {
                        received: "$500.00".to_owned(),
                        withdrawn: "$100.00".to_owned(),
                        net: "$400.00".to_owned(),
                    }),
                    held: "$900.00".to_owned(),
                    any: true,
                    ..TrustView::default()
                },
                generate: GenerateInvoiceView::default(),
                today: "2026-11-04".to_owned(),
            }
        });
        assert!(html.contains("Cleared trust activity"));
        assert!(html.contains("$375.00"));
        assert!(html.contains("Net cleared activity: $400.00"));
        assert!(!html.contains("$900.00"));
    }

    #[test]
    fn the_fee_structure_renders_resolved_rates() {
        let html = dioxus_ssr::render_element(rsx! {
            BillingTab {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                timer: None,
                entries: Vec::new(),
                fees: FeeStructureView {
                    hourly_rate: Some("$325.00".to_string()),
                    rate_history: Vec::new(),
                    flat_fee: Some("$5,000.00".to_string()),
                    team: Vec::new(),
                    edit_team: false,
                    edit_firm_default: false,
                },
                invoices: Vec::new(),
                expenses: Vec::new(),
                trust: TrustView::default(),
                generate: GenerateInvoiceView::default(),
                today: "2026-11-04".to_string(),
            }
        });
        assert!(html.contains("$325.00"), "missing [$325.00]");
        assert!(html.contains("$5,000.00"), "missing [$5,000.00]");
        assert!(
            html.contains("Flat fee agreed"),
            "missing [Flat fee agreed]"
        );
    }

    #[test]
    fn missing_rate_review_error_links_to_fee_structure() {
        let html = dioxus_ssr::render_element(rsx! {
            BillingTab {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                error: Some("Set the hourly rate for the date of service before approving billable time.".to_string()),
                timer: None,
                entries: Vec::new(),
                fees: FeeStructureView::default(),
                invoices: Vec::new(),
                expenses: Vec::new(),
                trust: TrustView::default(),
                generate: GenerateInvoiceView::default(),
                today: "2026-11-25".to_string(),
            }
        });
        assert!(html.contains("href=\"#fee-structure\""));
        assert!(html.contains("id=\"fee-structure\""));
    }

    #[test]
    fn fee_structure_explains_precedence_and_lists_visible_rate_changes() {
        let html = dioxus_ssr::render_element(rsx! {
            BillingTab {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                timer: None,
                entries: Vec::new(),
                fees: FeeStructureView {
                    hourly_rate: Some("$100.00".to_string()),
                    rate_history: vec![RateHistoryRow {
                        scope: "Matter override".to_string(),
                        effective_on: "2026-11-01".to_string(),
                        hourly_rate: "$100.00".to_string(),
                    }],
                    flat_fee: None,
                    team: vec![
                        TeamRateRow {
                            person_id: uuid::Uuid::from_u128(7),
                            name: "Waleed Amer".to_string(),
                            role: "Lead attorney".to_string(),
                            hourly_rate: "300.00".to_string(),
                            source: "Matter rate".to_string(),
                        },
                        TeamRateRow {
                            person_id: uuid::Uuid::from_u128(8),
                            name: "Casey Clerk".to_string(),
                            role: "Clerk".to_string(),
                            hourly_rate: String::new(),
                            source: "No rate".to_string(),
                        },
                    ],
                    edit_team: true,
                    edit_firm_default: true,
                },
                invoices: Vec::new(),
                expenses: Vec::new(),
                trust: TrustView::default(),
                generate: GenerateInvoiceView::default(),
                today: "2026-11-25".to_string(),
            }
        });
        assert!(html.contains("matter override takes effect"));
        assert!(html.contains("firm-wide rate applies"));
        assert!(html.contains("Rate history"));
        assert!(html.contains("2026-11-01"));
        assert!(html.contains("/app/projects/acme/rates"));
        assert!(
            html.contains(r#"value="2026-11-25""#),
            "the rate's date opens on today"
        );
        // One editable row per lawyer and clerk, each posting its person beside its rate.
        assert_eq!(html.matches(r#"name="hourly_rate""#).count(), 3);
        assert!(html.contains("/rates/firm-default"), "{html}");
        assert_eq!(html.matches(r#"name="person""#).count(), 2);
        assert!(html.contains(r#"value="300.00""#));
        assert!(html.contains("Hourly rate for Casey Clerk"));
        assert!(html.contains("Lead attorney") && html.contains("No rate"));
        assert!(html.contains("Save rates"));
    }

    /// Anyone else on the matter reads the team's rates without a form.
    #[test]
    fn only_the_lead_attorney_or_a_principal_edits_the_team_rates() {
        let html = dioxus_ssr::render_element(rsx! {
            TeamRates {
                code: "acme".to_string(),
                csrf: "token".to_string(),
                today: "2026-11-25".to_string(),
                team: vec![TeamRateRow {
                    person_id: uuid::Uuid::from_u128(7),
                    name: "Waleed Amer".to_string(),
                    role: "Lead attorney".to_string(),
                    hourly_rate: "300.00".to_string(),
                    source: "Matter rate".to_string(),
                }],
                edit: false,
            }
        });
        assert!(!html.contains("/app/projects/acme/rates"));
        assert!(!html.contains("<input"));
        assert!(html.contains("$300.00"));
        assert!(html.contains("lead attorney or a principal"));
        assert!(html.contains(crate::billing_pages::RATES_PATH));
    }

    #[test]
    #[cfg(feature = "server")]
    fn staged_change_links_to_its_repository_commit() {
        assert_eq!(
            commit_url(
                "https://forge.example/firm/matter.git",
                "0123456789abcdef0123456789abcdef01234567",
            )
            .as_deref(),
            Some(
                "https://forge.example/firm/matter/commit/0123456789abcdef0123456789abcdef01234567"
            )
        );
        assert!(commit_url(
            "javascript:alert(1)",
            "0123456789abcdef0123456789abcdef01234567"
        )
        .is_none());
    }

    #[test]
    fn a_ready_matter_offers_the_generate_action_whose_first_step_is_the_compose() {
        let html = ssr_billing_with(
            Vec::new(),
            Vec::new(),
            GenerateInvoiceView {
                ready: true,
                ..GenerateInvoiceView::default()
            },
            false,
        );
        assert!(
            html.contains("/app/projects/acme/invoices"),
            "missing [/app/projects/acme/invoices]"
        );
        assert!(
            html.contains("Generate invoice"),
            "missing [Generate invoice]"
        );
        // The draft-before-send promise is on the action's face.
        assert!(
            html.contains("Nothing reaches the client until you send the draft."),
            "missing [Nothing reaches the client until you send the draft.]"
        );
    }

    #[test]
    fn a_matter_without_work_can_review_an_advance_for_its_state_account() {
        let html = ssr_billing_with(
            Vec::new(),
            Vec::new(),
            GenerateInvoiceView {
                advance: Some(AdvanceDepositView {
                    request_id: uuid::Uuid::nil(),
                    account: "acct_State".into(),
                    state: "CA".into(),
                }),
                ..GenerateInvoiceView::default()
            },
            false,
        );
        assert!(html.contains("Create advance draft"));
        assert!(html.contains("reviewed the amount, description, and CA trust destination"));
        assert!(html.contains("name=\"advance_account\" value=\"acct_State\""));
    }

    #[test]
    #[cfg(feature = "server")]
    fn an_invoice_is_placed_by_its_destination_and_account() {
        let routes: Vec<store::firm_secrets::TrustRoute> = serde_json::from_value(serde_json::json!([
            {"firm": uuid::Uuid::nil(), "state": "WA", "account": "acct_Washington", "dedicated": true}
        ]))
        .unwrap();
        let placed = |destination: Option<&str>, account: Option<&str>| {
            let now = chrono::DateTime::<chrono::Utc>::UNIX_EPOCH;
            let invoice = serde_json::from_value(serde_json::json!({
                "id": uuid::Uuid::nil(), "project_id": uuid::Uuid::nil(), "source": "stripe",
                "external_id": null, "reference": "INV-1", "status": "draft", "amount_cents": 100,
                "amount_paid_cents": 0, "currency": "USD", "issued_on": null, "due_on": null, "payer": null,
                "memo": null, "status_reason": null, "client_visible": false, "stripe_account_id": account,
                "destination": destination, "inserted_at": now, "updated_at": now
            }))
            .unwrap();
            paid_into(&invoice, &routes)
        };
        let washington = Some(PaidInto::trust(Some("WA")));
        assert_eq!(placed(Some("trust"), Some("acct_Washington")), washington);
        // An imported invoice carries no destination; its account still names the IOLTA.
        assert_eq!(placed(None, Some("acct_Washington")), washington);
        assert_eq!(
            placed(Some("trust"), Some("acct_Retired")),
            Some(PaidInto::Trust(None))
        );
        assert_eq!(
            placed(Some("operating"), Some("acct_Firm")),
            Some(PaidInto::Operating)
        );
        assert_eq!(placed(None, Some("acct_Firm")), None);
        assert_eq!(placed(None, None), None);
    }

    #[test]
    #[cfg(feature = "server")]
    fn an_invoice_opens_in_the_stripe_account_that_holds_it() {
        assert_eq!(
            stripe_invoice_url(Some("acct_Washington"), "in_test"),
            "https://dashboard.stripe.com/acct_Washington/invoices/in_test"
        );
        assert_eq!(
            stripe_invoice_url(None, "in_test"),
            "https://dashboard.stripe.com/invoices/in_test"
        );
    }

    #[test]
    fn a_resumed_operating_draft_shows_its_account_and_asks_no_second_reason() {
        let html = ssr_billing_with(
            Vec::new(),
            Vec::new(),
            GenerateInvoiceView {
                ready: true,
                resuming: true,
                total: "$495.00".into(),
                stripe_iolta: Some(false),
                ..GenerateInvoiceView::default()
            },
            true,
        );
        assert!(html.contains("paid-into--operating") && html.contains("already approved"));
        assert!(!html.contains("operating_reason"));
    }

    #[test]
    fn nothing_to_invoice_is_a_disabled_action_with_an_explanation() {
        let html = ssr_billing_with(
            Vec::new(),
            Vec::new(),
            GenerateInvoiceView::default(),
            false,
        );
        assert!(
            html.contains("Nothing to invoice yet"),
            "missing [Nothing to invoice yet]"
        );
        // The section heading names the action; the action itself — the
        // button — must not render when there is nothing to invoice.
        assert!(
            !html.contains("matter-billing-generate-button"),
            "unexpectedly present: [matter-billing-generate-button]"
        );
    }

    #[test]
    fn a_pending_batch_resumes_instead_of_composing_anew() {
        let html = ssr_billing_with(
            Vec::new(),
            Vec::new(),
            GenerateInvoiceView {
                ready: true,
                resuming: true,
                ..GenerateInvoiceView::default()
            },
            false,
        );
        assert!(
            html.contains("Resume the pending invoice"),
            "missing [Resume the pending invoice]"
        );
        assert!(
            html.contains("resumes that exact invoice"),
            "missing [resumes that exact invoice]"
        );
    }

    #[test]
    fn the_confirm_step_shows_the_compose_and_the_one_button_that_raises() {
        let html = ssr_billing_with(
            Vec::new(),
            Vec::new(),
            GenerateInvoiceView {
                through: chrono::NaiveDate::from_ymd_opt(2026, 11, 3),
                ready: true,
                note: None,
                lines: vec![
                    PreviewLine {
                        description: "Drafted the motion to compel — 2026-11-03".to_string(),
                        amount: "$375.00".to_string(),
                        expense: None,
                    },
                    PreviewLine {
                        description: "Filing fee — Hamilton County".to_string(),
                        amount: "$120.00".to_string(),
                        expense: None,
                    },
                ],
                total: "$495.00".to_string(),
                resuming: false,
                flat_fee: false,
                digest: "digest-of-the-reviewed-compose".to_string(),
                stripe_iolta: Some(true),
                trust_state: Some("CA".to_string()),
                advance: None,
                held: Vec::new(),
                open_invoices: vec!["WE7DEXVW-0001 ($850.85, $850.85 due)".to_string()],
            },
            true,
        );
        assert!(
            html.contains("A sent invoice is still open"),
            "missing the open-invoice warning"
        );
        assert!(html.contains("WE7DEXVW-0001 ($850.85, $850.85 due)"));
        assert!(
            html.contains("Drafted the motion to compel — 2026-11-03"),
            "missing [Drafted the motion to compel — 2026-11-03]"
        );
        assert!(html.contains("$120.00"), "missing [$120.00]");
        assert!(html.contains("$495.00"), "missing [$495.00]");
        // The one provider-boundary write, plus the way back that isn't one.
        assert!(
            html.contains("matter-billing-raise-button"),
            "missing [matter-billing-raise-button]"
        );
        assert!(
            html.contains("Create Stripe draft"),
            "missing [Create Stripe draft]"
        );
        assert!(
            html.contains("name=\"confirm\" value=\"on\""),
            "missing [name=\"confirm\" value=\"on\"]"
        );
        // The confirmation is bound to the compose the attorney reviewed:
        // its fingerprint rides the form, and the command re-verifies it
        // against a fresh compose before anything is raised.
        assert!(
            html.contains("name=\"digest\" value=\"digest-of-the-reviewed-compose\""),
            "missing [name=\"digest\" value=\"digest-of-the-reviewed-compose\"]"
        );
        assert!(html.contains(r#"href="/app/projects/acme/billing""#));
        // Earned work collects into the state IOLTA; Operating is an optional, reasoned exception.
        assert!(
            html.contains("California IOLTA") && html.contains("Once earned"),
            "missing the trust destination"
        );
        assert!(
            html.contains("name=\"operating_reason\"") && !html.contains("required"),
            "the Operating exception is missing or required"
        );
    }

    // ---- the server-side reads, against PostgreSQL ----
    #[cfg(feature = "server")]
    mod server_reads {}
}
