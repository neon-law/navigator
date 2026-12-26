//! A matter's invoices from the CLI and API (LAW-506, LAW-507): compose a
//! draft Stripe invoice, send it after the lawyer's review, void it or mark
//! it uncollectible with a reason, record a payment, and record money
//! collected outside Stripe.
//!
//! A draft collects into the matter's trust account (ENG-1343) unless a
//! firm lawyer on the matter approves the Firm's Operating account for it
//! with a reason; an advance (a retainer or deposit) always collects into
//! trust. The destination is frozen with the draft and every later step uses
//! it. Nothing reaches the client until `send`.
//!
//! Admission is lawyer tier plus an embedded-Rego `route_allow` rule; the
//! matter question is asked once through [`store::access::matter_viewer`],
//! so a caller without firm-side participation gets the non-disclosing 404.
use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use billing::stripe::PaymentMethods;
use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use store::invoice_destinations::{self, DestinationError, OperatingRequest};
use store::matter_invoices::{self, MatterInvoice, MatterInvoiceError, Source, Status};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};
use crate::billing::{InvoiceLine, InvoiceRequest};
use crate::project_billing_api::{self as billing_api, InvoiceGenerationError};

pub(crate) mod dispatch;

#[derive(Debug, thiserror::Error)]
pub(crate) enum InvoiceError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("the invoice was created with another trust account; reconcile it before going on")]
    DestinationChanged,
    #[error(transparent)]
    Generation(#[from] InvoiceGenerationError),
    #[error(transparent)]
    Ledger(#[from] MatterInvoiceError),
    #[error(transparent)]
    Destination(#[from] DestinationError),
    #[error(transparent)]
    Billing(#[from] crate::billing::BillingError),
}

impl From<store::projects::ProjectStoreError> for InvoiceError {
    fn from(error: store::projects::ProjectStoreError) -> Self {
        Self::Generation(error.into())
    }
}

fn refusal(error: &InvoiceError, operation: &'static str, project: Uuid) -> Response {
    let status = match error {
        InvoiceError::Invalid(_)
        | InvoiceError::Ledger(MatterInvoiceError::Invalid(_))
        | InvoiceError::Destination(
            DestinationError::TrustRouteMissing
            | DestinationError::NotEligible
            | DestinationError::Invalid(_),
        ) => StatusCode::UNPROCESSABLE_ENTITY,
        InvoiceError::Destination(DestinationError::NotResponsibleLawyer) => StatusCode::FORBIDDEN,
        InvoiceError::Ledger(MatterInvoiceError::NotFound) => StatusCode::NOT_FOUND,
        InvoiceError::DestinationChanged
        | InvoiceError::Ledger(MatterInvoiceError::Conflict(_)) => StatusCode::CONFLICT,
        InvoiceError::Generation(inner) => {
            return billing_api::error(inner, project);
        }
        InvoiceError::Billing(_) => StatusCode::BAD_GATEWAY,
        InvoiceError::Destination(DestinationError::Database(_)) | InvoiceError::Ledger(_) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
    };
    let message = if status.is_server_error() {
        tracing::warn!(event = "matter_invoice_operation_failed", operation, project_id = %project, error = %error);
        "the invoice could not be written right now".to_owned()
    } else {
        error.to_string()
    };
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

fn reply<T: Serialize>(
    result: Result<T, InvoiceError>,
    created: bool,
    operation: &'static str,
    project: Uuid,
) -> Response {
    match result {
        Ok(value) if created => (StatusCode::CREATED, Json(value)).into_response(),
        Ok(value) => Json(value).into_response(),
        Err(error) => refusal(&error, operation, project),
    }
}

/// The firm-side caller and whether they are the matter's responsible
/// lawyer.
async fn authorize(
    state: &ApiState,
    session: &crate::session::SessionData,
    project: Uuid,
) -> Result<(Uuid, bool), ApiError> {
    let actor = session.person_id.ok_or(ApiError::Forbidden)?;
    let viewer =
        store::access::matter_viewer(&state.application_store, Some(actor), session.role, project)
            .await
            .map_err(ApiError::Db)?
            .filter(|viewer| viewer.is_firm_side())
            .ok_or(ApiError::NotFound)?;
    Ok((actor, viewer == store::access::MatterViewer::LawyerDri))
}

/// `GET .../invoices` — every invoice on the matter, newest first.
pub(crate) async fn list(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, project).await?;
    let invoices = matter_invoices::for_projects(&state.application_store, &[project])
        .await
        .map_err(InvoiceError::from);
    Ok(reply(invoices, false, "list_invoices", project))
}

/// A discount on one line or the whole invoice: a percent in basis points
/// or a fixed amount, always with the reason the client sees.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Discount {
    #[serde(default)]
    percent_bps: Option<u32>,
    #[serde(default)]
    amount_cents: Option<i64>,
    reason: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LineInput {
    description: String,
    #[serde(default = "one")]
    quantity: u32,
    unit_amount_cents: i64,
    #[serde(default)]
    discount: Option<Discount>,
}

const fn one() -> u32 {
    1
}

/// Credit for a payment already received and accounted for.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payment_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transfer_entry_id: Option<Uuid>,
    amount_cents: i64,
    reason: String,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Terms {
    #[default]
    OnReceipt,
    #[serde(rename = "net_15")]
    Net15,
    #[serde(rename = "net_30")]
    Net30,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Account {
    Trust,
    Operating,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftInput {
    request_id: Uuid,
    lines: Vec<LineInput>,
    #[serde(default)]
    terms: Terms,
    /// A due date in place of `terms`.
    #[serde(default)]
    due_on: Option<NaiveDate>,
    #[serde(default)]
    memo: Option<String>,
    #[serde(default)]
    discount: Option<Discount>,
    /// A Stripe promotion code the client was given.
    #[serde(default)]
    coupon: Option<String>,
    #[serde(default)]
    credit: Option<Credit>,
    #[serde(default)]
    replaces_invoice_id: Option<Uuid>,
    /// A retainer or deposit: unearned money, which collects into trust.
    #[serde(default)]
    advance: bool,
    /// Where the payment lands. Unset, every invoice collects into the matter's state IOLTA; Operating is an
    /// explicit exception for earned work.
    #[serde(default)]
    account: Option<Account>,
    #[serde(default)]
    operating_reason: Option<String>,
    /// Whether the client may also pay by card. Unset, the invoice is paid by ACH only; an IOLTA invoice always is.
    #[serde(default)]
    allow_card: bool,
}

/// Validate a reason the client sees.
fn reason(text: &str) -> Result<&str, InvoiceError> {
    let text = text.trim();
    if text.is_empty() || text.len() > 300 {
        return Err(InvoiceError::Invalid(
            "a discount or credit needs a reason of 1 to 300 characters",
        ));
    }
    Ok(text)
}

/// How much a discount takes off `base`, never more than `base`.
fn discount_cents(discount: &Discount, base: i64) -> Result<i64, InvoiceError> {
    let off =
        match (discount.percent_bps, discount.amount_cents) {
            (Some(bps), None) if (1..=10_000).contains(&bps) => base * i64::from(bps) / 10_000,
            (None, Some(cents)) if cents > 0 && cents <= base => cents,
            _ => return Err(InvoiceError::Invalid(
                "a discount is a percent from 0.01% to 100% or an amount up to what it discounts",
            )),
        };
    Ok(off)
}

fn line(description: String, cents: i64) -> InvoiceLine {
    InvoiceLine {
        description,
        quantity: 1,
        unit_amount_cents: cents,
        account_code: "200".to_owned(),
        project_cost_id: None,
        cost_source_reference: None,
    }
}

/// The Stripe lines of a draft: each line, then its discount or write-off,
/// then the invoice discount, then the credit. A balance below zero is
/// refused; a zero balance is a record with nothing to pay.
fn compose(
    items: &[LineInput],
    whole: Option<&Discount>,
    credit: Option<&Credit>,
) -> Result<(Vec<InvoiceLine>, i64), InvoiceError> {
    if items.is_empty() || items.len() > 100 {
        return Err(InvoiceError::Invalid("an invoice has 1 to 100 lines"));
    }
    let mut lines = Vec::new();
    let mut total = 0i64;
    for item in items {
        let description = item.description.trim();
        if description.is_empty()
            || description.len() > 500
            || item.quantity == 0
            || item.quantity > 10_000
            || !(1..=100_000_000).contains(&item.unit_amount_cents)
        {
            return Err(InvoiceError::Invalid(
                "a line has a description, a quantity of 1 to 10,000, and a unit price above $0",
            ));
        }
        let amount = item.unit_amount_cents * i64::from(item.quantity);
        let label = if item.quantity == 1 {
            description.to_owned()
        } else {
            format!(
                "{description} ({} × ${}.{:02})",
                item.quantity,
                item.unit_amount_cents / 100,
                item.unit_amount_cents % 100
            )
        };
        lines.push(line(label, amount));
        total += amount;
        if let Some(discount) = &item.discount {
            let off = discount_cents(discount, amount)?;
            let kind = if off == amount {
                "Write-off"
            } else {
                "Discount"
            };
            lines.push(line(
                format!("{kind}: {description} — {}", reason(&discount.reason)?),
                -off,
            ));
            total -= off;
        }
    }
    if let Some(discount) = whole {
        let off = discount_cents(discount, total)?;
        lines.push(line(
            format!("Discount — {}", reason(&discount.reason)?),
            -off,
        ));
        total -= off;
    }
    if let Some(credit) = credit {
        if credit.payment_id.is_some() == credit.transfer_entry_id.is_some() {
            return Err(InvoiceError::Invalid(
                "Select one payment or cleared trust transfer",
            ));
        }
        if credit.amount_cents <= 0 || credit.amount_cents > total {
            return Err(InvoiceError::Invalid(
                "a credit is above $0 and no more than the balance",
            ));
        }
        lines.push(line(
            format!("Credit already received — {}", reason(&credit.reason)?),
            -credit.amount_cents,
        ));
        total -= credit.amount_cents;
    }
    Ok((lines, total))
}

fn due_on(
    day: Option<NaiveDate>,
    terms: Terms,
    today: NaiveDate,
) -> Result<NaiveDate, InvoiceError> {
    let due = match (day, terms) {
        (Some(day), Terms::OnReceipt) if day >= today => day,
        (Some(_), _) => {
            return Err(InvoiceError::Invalid(
                "name terms or a due date today or later, not both",
            ))
        }
        (None, Terms::OnReceipt) => today,
        (None, Terms::Net15) => today + chrono::Days::new(15),
        (None, Terms::Net30) => today + chrono::Days::new(30),
    };
    Ok(due)
}

/// The draft as the command answers it.
#[derive(Debug, Serialize)]
pub(crate) struct Draft {
    #[serde(flatten)]
    invoice: MatterInvoice,
    line_items: Vec<InvoiceLine>,
    coupon: Option<String>,
    allow_card: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    replacement: Option<ReplacementPreview>,
}

#[derive(Debug, Serialize)]
struct ReplacementPreview {
    original_invoice_id: Uuid,
    original_total_cents: i64,
    carried_cents: i64,
    replacement_due_cents: i64,
}

/// `POST .../invoices/drafts` — compose one draft Stripe invoice.
pub(crate) async fn create(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    Path(project): Path<Uuid>,
    Json(input): Json<DraftInput>,
) -> Result<Response, ApiError> {
    let (actor, _) = authorize(&state, &session, project).await?;
    let result = draft(&state, kms.as_ref(), project, actor, &input).await;
    Ok(reply(result, true, "create_invoice", project))
}

/// The memo the client sees, trimmed; at most 1,000 characters.
fn memo(text: Option<&str>) -> Result<Option<&str>, InvoiceError> {
    let memo = text.map(str::trim).filter(|memo| !memo.is_empty());
    if memo.is_some_and(|memo| memo.len() > 1000) {
        return Err(InvoiceError::Invalid("a memo is at most 1,000 characters"));
    }
    Ok(memo)
}

/// Where a draft collects: a replayed request keeps the destination it was
/// frozen with; a new one is chosen from the trust route or an Operating
/// approval. `None` is Operating, with the approval's request.
fn destination(
    existing: Option<&MatterInvoice>,
    input: &DraftInput,
    route: Option<store::firm_secrets::TrustRoute>,
) -> Result<
    (
        Option<store::firm_secrets::TrustRoute>,
        Option<OperatingRequest>,
    ),
    InvoiceError,
> {
    // Every invoice collects into the matter's state IOLTA; Operating is an explicit exception.
    let account = input.account.unwrap_or(Account::Trust);
    let operating = existing.map_or(account == Account::Operating, |invoice| {
        invoice.destination.as_deref() == Some("operating")
    });
    if input.allow_card && !operating {
        return Err(InvoiceError::Invalid(
            "an IOLTA invoice is paid by ACH only; a card goes with --account operating",
        ));
    }
    let request = operating.then(|| OperatingRequest {
        reason: input
            .operating_reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .unwrap_or(invoice_destinations::EARNED_WORK)
            .to_owned(),
    });
    let route = match (existing, operating) {
        (Some(_), true) => None,
        (Some(_), false) => Some(route.ok_or(DestinationError::TrustRouteMissing)?),
        (None, false) if input.operating_reason.is_some() => {
            return Err(InvoiceError::Invalid(
                "an Operating reason goes with --account operating",
            ))
        }
        (None, _) => invoice_destinations::choose(route, request.as_ref(), input.advance)?,
    };
    Ok((route, request))
}

/// How the client may pay `invoice`. Only an Operating invoice takes a card; an IOLTA invoice is paid by ACH.
fn payment_methods(invoice: &MatterInvoice, allow_card: bool) -> PaymentMethods {
    if allow_card && invoice.destination.as_deref() == Some("operating") {
        PaymentMethods::AchOrCard
    } else {
        PaymentMethods::AchOnly
    }
}

/// Whether a frozen composition lets the client pay by card.
fn allows_card(composition: &serde_json::Value) -> bool {
    composition["allow_card"] == true
}

/// Create the frozen draft in Stripe for the billed Person's Customer,
/// keyed by its ledger row so a retry converges on one draft.
async fn in_stripe(
    stripe: &billing::stripe::StripeInvoiceClient<'_>,
    firm: Uuid,
    account: &str,
    party: &store::persons::Person,
    ledger: &MatterInvoice,
    line_items: &[InvoiceLine],
    (input, memo): (&DraftInput, Option<&str>),
) -> Result<String, InvoiceError> {
    let request = InvoiceRequest {
        contact_id: None,
        contact_name: party.name.clone(),
        contact_email: party.email.clone(),
        reference: ledger.reference.clone(),
        line_items: line_items.to_vec(),
        issued_date: ledger.issued_on,
        due_date: ledger.due_on,
    };
    let pg = billing_api::postgres_db().await?;
    let customer =
        crate::stripe_customers_api::ensure_customer(&pg, stripe, firm, account, party.id).await?;
    let draft = billing::stripe::ComposedDraft {
        request: &request,
        customer: &customer,
        promotion_code: input.coupon.as_deref(),
        memo,
        payment_methods: payment_methods(ledger, input.allow_card),
    };
    Ok(stripe.create_composed_draft(ledger.id, &draft).await?.0)
}

async fn replacement_preview(
    project_id: Uuid,
    input: &DraftInput,
    line_items: &mut Vec<InvoiceLine>,
    total: &mut i64,
) -> Result<Option<ReplacementPreview>, InvoiceError> {
    let Some(id) = input.replaces_invoice_id else {
        return Ok(None);
    };
    if input.credit.is_some() || input.coupon.is_some() || input.advance {
        return Err(InvoiceError::Invalid(
            "A replacement carries the original payments and total",
        ));
    }
    let original = matter_invoices::find(project_id, id)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    if original.currency != "USD" || *total != original.amount_cents {
        return Err(InvoiceError::Invalid(
            "The replacement must match the original invoice total and currency",
        ));
    }
    let credit = original.amount_paid_cents.min(original.amount_cents);
    if credit > 0 {
        line_items.push(line("Payments already applied".to_owned(), -credit));
        *total -= credit;
    }
    Ok(Some(ReplacementPreview {
        original_invoice_id: id,
        original_total_cents: original.amount_cents,
        carried_cents: credit,
        replacement_due_cents: *total,
    }))
}

fn draft_composition(
    input: &DraftInput,
    line_items: &[InvoiceLine],
    replacement: Option<&ReplacementPreview>,
) -> serde_json::Value {
    let mut composition = serde_json::json!({
        "line_items": line_items, "coupon": input.coupon, "advance": input.advance,
    });
    if let Some(credit) = &input.credit {
        composition["credit"] = serde_json::json!(credit);
    }
    if input.allow_card {
        composition["allow_card"] = true.into();
    }
    if let Some(preview) = replacement {
        composition["replaces_invoice_id"] = serde_json::json!(preview.original_invoice_id);
        composition["carried_cents"] = serde_json::json!(preview.carried_cents);
    }
    composition
}

/// A repeated request stays in the Stripe account that holds its invoice.
fn require_same_account(
    existing: Option<&MatterInvoice>,
    account: &str,
) -> Result<(), InvoiceError> {
    if existing.is_some_and(|invoice| invoice.stripe_account_id.as_deref() != Some(account)) {
        return Err(InvoiceError::DestinationChanged);
    }
    Ok(())
}

/// A repeated request asks for the amount it first recorded.
fn require_same_total(ledger: &MatterInvoice, total: i64) -> Result<(), InvoiceError> {
    if ledger.amount_cents != total {
        return Err(MatterInvoiceError::Conflict("request id").into());
    }
    Ok(())
}

async fn draft(
    state: &ApiState,
    kms: &dyn cloud::RuntimeKms,
    project_id: Uuid,
    actor: Uuid,
    input: &DraftInput,
) -> Result<Draft, InvoiceError> {
    let (mut line_items, mut total) =
        compose(&input.lines, input.discount.as_ref(), input.credit.as_ref())?;
    let replacement = replacement_preview(project_id, input, &mut line_items, &mut total).await?;
    let today = Utc::now().date_naive();
    let due = due_on(input.due_on, input.terms, today)?;
    let memo = memo(input.memo.as_deref())?;
    let store = &state.application_store;
    let project = store::projects::find_by_id(store, project_id)
        .await?
        .ok_or(InvoiceGenerationError::NoMatter)?;
    let firm = project
        .firm_id
        .ok_or(InvoiceGenerationError::StripeUnavailable)?;
    let route = store::firm_secrets::stripe_trust_route(store, &project)
        .await
        .map_err(|_| InvoiceGenerationError::StripeUnavailable)?;
    let existing = matter_invoices::by_request(project_id, input.request_id).await?;
    let (route, request) = destination(existing.as_ref(), input, route)?;
    let kind = route.as_ref().map_or(
        store::firm_secrets::IntegrationSecretKind::StripeOperatingAppKey,
        store::firm_secrets::TrustRoute::credential_kind,
    );
    let key = billing_api::stripe_credential(store, kms, firm, kind)
        .await?
        .ok_or(InvoiceGenerationError::StripeUnavailable)?;
    let stripe = billing_api::stripe_client(&key, route.as_ref()).await?;
    let account = stripe.account_id().await?;
    require_same_account(existing.as_ref(), &account)?;
    let party = billing_api::billed_party(store, project_id)
        .await?
        .ok_or(InvoiceGenerationError::NoBilledParty)?;
    let composition = draft_composition(input, &line_items, replacement.as_ref());
    let plan = matter_invoices::DraftPlan {
        project_id,
        request_id: input.request_id,
        reference: billing_api::matter_reference(&project.code),
        amount_cents: total,
        currency: "USD".to_owned(),
        issued_on: today,
        due_on: due,
        memo: memo.map(str::to_owned),
        composition: composition.clone(),
        destination: if route.is_some() {
            "trust"
        } else {
            "operating"
        },
        trust_state: route.as_ref().map(|route| route.state.clone()),
        stripe_account_id: account.clone(),
        destination_approval_id: None,
        billed_person_id: party.id,
        created_by: actor,
    };
    let ledger = match (&request, &existing) {
        (_, Some(existing)) => existing.clone(),
        (Some(request), None) => {
            let digest = hex::encode(Sha256::digest(composition.to_string()));
            matter_invoices::insert_pending_operating(&plan, firm, &request.reason, &digest).await?
        }
        (None, None) => matter_invoices::insert_pending(&plan).await?,
    };
    require_same_total(&ledger, total)?;
    matter_invoices::check_draft_composition(project_id, ledger.id, &composition).await?;
    let stripe_id = if let Some(id) = ledger.external_id.clone() {
        id
    } else {
        in_stripe(
            &stripe,
            firm,
            &account,
            &party,
            &ledger,
            &line_items,
            (input, memo),
        )
        .await?
    };
    let invoice = matter_invoices::attach_stripe(project_id, ledger.id, &stripe_id).await?;
    Ok(Draft {
        invoice,
        line_items,
        coupon: input.coupon.clone(),
        allow_card: input.allow_card,
        replacement,
    })
}

/// The Stripe client for an invoice already frozen to its destination. The account comes from the invoice, not the
/// matter's current state, so an issued invoice stays readable, payable, and voidable after its matter moves.
pub(crate) async fn client_for<'a>(
    store: &store::application_store::ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    key: &'a mut Option<store::firm_secrets::ResolvedCredential>,
    project_id: Uuid,
    invoice: &MatterInvoice,
) -> Result<billing::stripe::StripeInvoiceClient<'a>, InvoiceError> {
    let project = store::projects::find_by_id(store, project_id)
        .await?
        .ok_or(InvoiceGenerationError::NoMatter)?;
    let firm = project
        .firm_id
        .ok_or(InvoiceGenerationError::StripeUnavailable)?;
    let route = if invoice.destination.as_deref() == Some("operating") {
        None
    } else {
        let route = store::firm_secrets::firm_trust_routes(firm)
            .map_err(|_| InvoiceGenerationError::StripeUnavailable)?
            .into_iter()
            .find(|route| Some(route.account.as_str()) == invoice.stripe_account_id.as_deref());
        if route.is_none() && invoice.destination.as_deref() == Some("trust") {
            return Err(InvoiceError::DestinationChanged);
        }
        route
    };
    let kind = route.as_ref().map_or(
        store::firm_secrets::IntegrationSecretKind::StripeOperatingAppKey,
        store::firm_secrets::TrustRoute::credential_kind,
    );
    *key = billing_api::stripe_credential(store, kms, firm, kind).await?;
    let key = key
        .as_ref()
        .ok_or(InvoiceGenerationError::StripeUnavailable)?;
    let stripe = billing_api::stripe_client(key, route.as_ref()).await?;
    if invoice.stripe_account_id.as_deref() != Some(stripe.account_id().await?.as_str()) {
        return Err(InvoiceError::DestinationChanged);
    }
    Ok(stripe)
}

/// An invoice goes to the client only while it collects into the matter's current IOLTA.
async fn require_current_trust_account(
    store: &store::application_store::ApplicationStore,
    invoice: &MatterInvoice,
) -> Result<(), InvoiceError> {
    if invoice.destination.as_deref() == Some("trust") {
        let project = store::projects::find_by_id(store, invoice.project_id)
            .await?
            .ok_or(InvoiceGenerationError::NoMatter)?;
        let route = store::firm_secrets::stripe_trust_route(store, &project)
            .await
            .map_err(|_| InvoiceGenerationError::StripeUnavailable)?;
        (route.map(|route| route.account) == invoice.stripe_account_id)
            .then_some(())
            .ok_or(InvoiceError::DestinationChanged)?;
    }
    Ok(())
}

async fn stripe_invoice(project: Uuid, id: Uuid) -> Result<(MatterInvoice, String), InvoiceError> {
    let invoice = matter_invoices::find(project, id)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    let stripe_id = invoice
        .external_id
        .clone()
        .filter(|_| invoice.source == Source::Stripe)
        .ok_or(InvoiceError::Invalid(
            "only a Stripe invoice is sent from Navigator",
        ))?;
    Ok((invoice, stripe_id))
}

/// `POST .../invoices/{invoice}/send` — finalize the reviewed draft and send
/// it. A zero-balance invoice is finalized as a record and not sent.
pub(crate) async fn send(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    dispatch: Option<Extension<dispatch::Workflow>>,
    Path((project, id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, project).await?;
    if let Some(Extension(workflow)) = dispatch {
        return Ok(dispatch::send(&workflow, project, id).await);
    }
    let result = send_invoice(&state.application_store, kms.as_ref(), project, id).await;
    Ok(reply(result, false, "send_invoice", project))
}

pub(crate) async fn send_invoice(
    store: &store::application_store::ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    project: Uuid,
    id: Uuid,
) -> Result<MatterInvoice, InvoiceError> {
    let submitted = dispatch_to_stripe(store, kms, project, id, None).await?;
    publish_dispatch(project, id, submitted).await
}

async fn publish_dispatch(
    project: Uuid,
    id: Uuid,
    submitted: Option<bool>,
) -> Result<MatterInvoice, InvoiceError> {
    match submitted {
        Some(sent) => Ok(matter_invoices::confirm_stripe_send(project, id, sent).await?),
        None => Ok(stripe_invoice(project, id).await?.0),
    }
}

async fn dispatch_to_stripe(
    store: &store::application_store::ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    project: Uuid,
    id: Uuid,
    approved_at: Option<chrono::DateTime<Utc>>,
) -> Result<Option<bool>, InvoiceError> {
    let (invoice, stripe_id) = stripe_invoice(project, id).await?;
    let replacement = matter_invoices::require_replacement_review(id).await?;
    // A draft sends. So does a Navigator-composed invoice that Stripe finalized but the client was never sent: an
    // earlier attempt that stopped between the two steps, or one finalized in Stripe. Retrying is safe.
    let unfinished =
        invoice.status == Status::Sent && !invoice.client_visible && invoice.destination.is_some();
    if invoice.status != Status::Draft && !unfinished {
        return Ok(None);
    }
    matter_invoices::require_current_credit(project, id).await?;
    let mut key = None;
    let stripe = client_for(store, kms, &mut key, project, &invoice).await?;
    let current = stripe
        .invoice_if_exists(&stripe_id)
        .await?
        .ok_or(InvoiceError::Invalid(
            "Stripe no longer has this draft; refresh it from Stripe",
        ))?;
    if let Some(approved_at) = approved_at {
        if current.total != invoice.amount_cents {
            return Err(InvoiceError::Ledger(MatterInvoiceError::Conflict(
                "Stripe balance differs from the reviewed invoice",
            )));
        }
        if current.status == "paid" && current.total == 0 && invoice.amount_cents == 0 {
            return Ok(Some(false));
        }
        if matches!(current.status.as_str(), "open" | "paid")
            && current.total == invoice.amount_cents
        {
            let account = invoice.stripe_account_id.as_deref();
            let account = account.expect("invariant: client_for matched the invoice's account");
            if stripe
                .invoice_was_sent(account, &stripe_id, invoice.inserted_at.timestamp())
                .await?
            {
                return Ok(Some(true));
            }
        }
        // The provider can forget an idempotency key after 24 hours.
        if Utc::now() - approved_at >= chrono::TimeDelta::hours(23) {
            return Err(InvoiceError::Ledger(MatterInvoiceError::Conflict(
                "invoice send approval expired; verify Stripe delivery before retrying",
            )));
        }
    }
    require_current_trust_account(store, &invoice).await?;
    let sent =
        match current.status.as_str() {
            "draft" => {
                let (composition, _) = matter_invoices::composed(project, id).await?;
                stripe
                    .finalize_and_send(
                        invoice.id,
                        &stripe_id,
                        (replacement || approved_at.is_some()).then_some(invoice.amount_cents),
                        payment_methods(&invoice, allows_card(&composition)),
                    )
                    .await?
            }
            "open" if current.total == invoice.amount_cents => {
                stripe.send_finalized(invoice.id, &stripe_id).await?
            }
            _ => return Err(InvoiceError::Invalid(
                "Stripe shows this invoice as already settled or closed; refresh it from Stripe",
            )),
        };
    Ok(Some(sent.total != 0))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReplacementApproval {
    original_inactive: bool,
}

pub(crate) async fn approve_replacement(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, invoice)): Path<(Uuid, Uuid)>,
    Json(input): Json<ReplacementApproval>,
) -> Result<Response, ApiError> {
    let (actor, responsible) = authorize(&state, &session, project).await?;
    let result = if responsible {
        matter_invoices::approve_replacement(project, invoice, actor, input.original_inactive)
            .await
            .map_err(InvoiceError::from)
    } else {
        Err(DestinationError::NotResponsibleLawyer.into())
    };
    Ok(reply(result, false, "approve_invoice_replacement", project))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloseInput {
    reason: String,
}

/// `POST .../invoices/{invoice}/{void,uncollectible}` — close a sent
/// invoice with the reason, in Stripe first for a Stripe invoice.
pub(crate) async fn close(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    Path((project, id, verb)): Path<(Uuid, Uuid, String)>,
    Json(input): Json<CloseInput>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, project).await?;
    let status = match verb.as_str() {
        "void" => Status::Void,
        "uncollectible" => Status::Uncollectible,
        _ => return Err(ApiError::NotFound),
    };
    let result = async {
        let invoice = matter_invoices::find(project, id)
            .await?
            .ok_or(MatterInvoiceError::NotFound)?;
        if input.reason.trim().is_empty() {
            return Err(InvoiceError::Invalid(
                "voiding or marking an invoice uncollectible needs a reason",
            ));
        }
        // Navigator may be behind Stripe (finalized or sent there): read Stripe before refusing.
        let invoice = if invoice.source == Source::Stripe && invoice.status == Status::Draft {
            crate::stripe_invoice_webhook::refresh(
                &state.application_store,
                kms.as_ref(),
                &invoice,
            )
            .await
            .map_err(|_| InvoiceError::Invalid("the invoice could not be read from Stripe"))?;
            matter_invoices::find(project, id)
                .await?
                .ok_or(MatterInvoiceError::NotFound)?
        } else {
            invoice
        };
        if invoice.source == Source::Stripe && invoice.status != status {
            if invoice.status != Status::Sent {
                return Err(InvoiceError::Invalid(
                    "only a sent Stripe invoice is voided or marked uncollectible",
                ));
            }
            let (_, stripe_id) = stripe_invoice(project, id).await?;
            let mut key = None;
            let stripe = client_for(
                &state.application_store,
                kms.as_ref(),
                &mut key,
                project,
                &invoice,
            )
            .await?;
            stripe
                .close_invoice(invoice.id, &stripe_id, status == Status::Uncollectible)
                .await?;
        }
        Ok(matter_invoices::set_status(project, id, status, Some(&input.reason)).await?)
    }
    .await;
    Ok(reply(result, false, "close_invoice", project))
}

/// `POST .../invoices/{invoice}/delete-draft` — delete a Stripe draft that was never sent.
pub(crate) async fn delete_draft(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    Path((project, id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    let (actor, _) = authorize(&state, &session, project).await?;
    let result =
        delete_stripe_draft(&state.application_store, kms.as_ref(), project, id, actor).await;
    Ok(reply(result, false, "delete_invoice_draft", project))
}

/// Delete a never-sent Stripe draft (Waleed, 2026-12-07): in Stripe first, then the matter invoice is voided with
/// the reason and its time and expenses return to unbilled. A draft Stripe already deleted closes the same way; one
/// Stripe has finalized is refused, to be voided instead.
pub(crate) async fn delete_stripe_draft(
    store: &store::application_store::ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    project: Uuid,
    id: Uuid,
    actor: Uuid,
) -> Result<MatterInvoice, InvoiceError> {
    let (invoice, stripe_id) = stripe_invoice(project, id).await?;
    if invoice.status == Status::Void {
        return Ok(invoice);
    }
    if invoice.status != Status::Draft {
        return Err(InvoiceError::Invalid(
            "only a draft that was never sent can be deleted; void a sent invoice instead",
        ));
    }
    let mut key = None;
    let stripe = client_for(store, kms, &mut key, project, &invoice).await?;
    match stripe.invoice_if_exists(&stripe_id).await? {
        None => {}
        Some(current) if current.status == "draft" => stripe.delete_draft(&stripe_id).await?,
        Some(_) => return Err(InvoiceError::Invalid(
            "Stripe has already finalized this invoice; refresh it from Stripe and void it instead",
        )),
    }
    Ok(matter_invoices::release_deleted_draft(
        project,
        id,
        Some(actor),
        "Draft deleted before it was sent",
    )
    .await?)
}

/// `GET .../invoices/{invoice}` — one invoice with the lines it was composed with.
pub(crate) async fn show(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, project).await?;
    Ok(reply(
        detail(project, id).await,
        false,
        "show_invoice",
        project,
    ))
}

async fn detail(project: Uuid, id: Uuid) -> Result<Draft, InvoiceError> {
    let invoice = matter_invoices::find(project, id)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    let (composition, _) = matter_invoices::composed(project, id).await?;
    Ok(Draft {
        invoice,
        line_items: serde_json::from_value(composition["line_items"].clone()).unwrap_or_default(),
        coupon: composition["coupon"].as_str().map(str::to_owned),
        allow_card: allows_card(&composition),
        replacement: None,
    })
}

/// What a lawyer changes on an unsent draft. An absent field keeps what the draft has.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftUpdate {
    #[serde(default)]
    terms: Option<Terms>,
    /// A due date in place of `terms`.
    #[serde(default)]
    due_on: Option<NaiveDate>,
    /// The memo the client sees; an empty memo clears it.
    #[serde(default)]
    memo: Option<String>,
    /// The lines that replace the draft's lines.
    #[serde(default)]
    lines: Option<Vec<LineInput>>,
    #[serde(default)]
    discount: Option<Discount>,
}

/// Why an invoice in `status` is not edited, naming the verb that applies. `None` is an unsent draft.
fn edit_refusal(status: Status) -> Option<&'static str> {
    match status {
        Status::Draft => None,
        Status::Pending => {
            Some("the draft is not in Stripe yet; repeat `invoice create` with its request id")
        }
        Status::Sent | Status::Disputed => Some(
            "a sent invoice is not edited; `invoice void` it, then `invoice create` a new draft",
        ),
        Status::Paid => {
            Some("a paid invoice is not edited; `invoice create` a new draft for a further charge")
        }
        Status::Void | Status::Uncollectible => {
            Some("a closed invoice is not edited; `invoice create` a new draft")
        }
    }
}

/// `POST .../invoices/{invoice}/update` — change an unsent draft's due date, memo, or lines. The invoice keeps its
/// id and nothing is sent.
pub(crate) async fn update(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    Path((project, id)): Path<(Uuid, Uuid)>,
    Json(input): Json<DraftUpdate>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, project).await?;
    let result =
        update_stripe_draft(&state.application_store, kms.as_ref(), project, id, &input).await;
    Ok(reply(result, false, "update_invoice_draft", project))
}

/// Edit an unsent Stripe draft: in Stripe first, then on the ledger, so a failed edit leaves the ledger as the
/// lawyer last reviewed it and repeating the edit converges.
async fn update_stripe_draft(
    store: &store::application_store::ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    project: Uuid,
    id: Uuid,
    input: &DraftUpdate,
) -> Result<Draft, InvoiceError> {
    let found = matter_invoices::find(project, id)
        .await?
        .ok_or(MatterInvoiceError::NotFound)?;
    if let Some(why) = edit_refusal(found.status) {
        return Err(InvoiceError::Invalid(why));
    }
    let (invoice, stripe_id) = stripe_invoice(project, id).await?;
    let due = match (input.due_on, input.terms) {
        (None, None) => None,
        (day, terms) => Some(due_on(
            day,
            terms.unwrap_or_default(),
            Utc::now().date_naive(),
        )?),
    };
    let text = memo(input.memo.as_deref())?;
    let lines = match &input.lines {
        Some(items) => Some(compose(items, input.discount.as_ref(), None)?),
        None if input.discount.is_some() => {
            return Err(InvoiceError::Invalid(
                "a discount goes with the lines it discounts",
            ))
        }
        None => None,
    };
    if due.is_none() && input.memo.is_none() && lines.is_none() {
        return Err(InvoiceError::Invalid(
            "name a due date, terms, a memo, or lines to change",
        ));
    }
    let (composition, fixed) = matter_invoices::composed(project, id).await?;
    if lines.is_some() && fixed {
        return Err(InvoiceError::Invalid(
            "this draft's lines carry approved time or expenses, a credit, a replacement, or an Operating \
             approval; `invoice delete-draft` it, then create it again",
        ));
    }
    let mut key = None;
    let stripe = client_for(store, kms, &mut key, project, &invoice).await?;
    match stripe.invoice_if_exists(&stripe_id).await? {
        Some(current) if current.status == "draft" => {}
        Some(_) => return Err(InvoiceError::Invalid(
            "Stripe has already finalized this invoice; refresh it from Stripe and void it instead",
        )),
        None => {
            return Err(InvoiceError::Invalid(
                "Stripe no longer has this draft; refresh it from Stripe",
            ))
        }
    }
    let mut edit = matter_invoices::DraftEdit {
        due_on: due,
        ..matter_invoices::DraftEdit::default()
    };
    let mut provider = billing::stripe::DraftEdit {
        due_date: due,
        memo: None,
        lines: None,
        discounted: !composition["coupon"].is_null(),
    };
    if input.memo.is_some() {
        edit.memo = Some(text.map(str::to_owned));
        provider.memo = Some(text.unwrap_or_default());
    }
    if let Some((items, total)) = &lines {
        edit.lines = Some((serde_json::json!(items), *total));
        provider.lines = Some(items);
    }
    stripe.update_draft(&stripe_id, &provider).await?;
    matter_invoices::update_draft(project, id, &edit).await?;
    detail(project, id).await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PaymentInput {
    amount_cents: i64,
    received_on: NaiveDate,
    source: Source,
    #[serde(default)]
    external_id: Option<String>,
    #[serde(default)]
    payer: Option<String>,
    /// Why the payment is recorded here: a partial payment, a check, cash.
    reason: String,
}

/// List existing receipts for a firm-side viewer of this matter.
pub(crate) async fn payments(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, project).await?;
    let result = async {
        matter_invoices::find(project, id)
            .await?
            .ok_or(MatterInvoiceError::NotFound)?;
        matter_invoices::payments(id)
            .await
            .map_err(InvoiceError::from)
    }
    .await;
    Ok(reply(result, false, "invoice_payments", project))
}

/// `POST .../invoices/{invoice}/payments` — record a payment received
/// outside Stripe, in full or in part, with the reason.
pub(crate) async fn payment(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, id)): Path<(Uuid, Uuid)>,
    Json(input): Json<PaymentInput>,
) -> Result<Response, ApiError> {
    let (actor, _) = authorize(&state, &session, project).await?;
    let result = async {
        if input.reason.trim().is_empty() || input.source == Source::Stripe {
            return Err(InvoiceError::Invalid(
                "a recorded payment names its reason and a source other than Stripe",
            ));
        }
        let (invoice, payment) = matter_invoices::record_payment(
            project,
            id,
            Some(actor),
            &matter_invoices::NewPayment {
                amount_cents: input.amount_cents,
                received_on: input.received_on,
                source: input.source,
                external_id: input.external_id.clone(),
                payer: input.payer.clone(),
                memo: Some(input.reason.clone()),
                client_visible: true,
            },
        )
        .await?;
        Ok(serde_json::json!({ "invoice": invoice, "payment": payment }))
    }
    .await;
    Ok(reply(result, true, "record_payment", project))
}

/// `POST .../invoices/records` — record an invoice paid or issued outside
/// Stripe: in person, by check, by wire, or otherwise.
pub(crate) async fn record(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
    Json(input): Json<matter_invoices::NewRecord>,
) -> Result<Response, ApiError> {
    let (actor, _) = authorize(&state, &session, project).await?;
    let result = matter_invoices::record(project, Some(actor), &input)
        .await
        .map_err(InvoiceError::from);
    Ok(reply(result, true, "record_invoice", project))
}

/// Attach the exact client-shared PDF for an issued invoice recorded outside Stripe.
pub(crate) async fn attach_pdf(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, invoice)): Path<(Uuid, Uuid)>,
    Json(input): Json<matter_invoices::AttachInvoicePdf>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, project).await?;
    let result = matter_invoices::attach_invoice_pdf(project, invoice, &input)
        .await
        .map_err(InvoiceError::from);
    Ok(reply(result, false, "attach_invoice_pdf", project))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StripeImport {
    external_id: String,
    operating: bool,
}

pub(crate) async fn import_stripe(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    Path(project): Path<Uuid>,
    Json(input): Json<StripeImport>,
) -> Result<Response, ApiError> {
    let (actor, _) = authorize(&state, &session, project).await?;
    let result = async {
        let store = &state.application_store;
        let matter = store::projects::find_by_id(store, project)
            .await?
            .ok_or(InvoiceGenerationError::NoMatter)?;
        let firm = matter
            .firm_id
            .ok_or(InvoiceGenerationError::StripeUnavailable)?;
        let route = if input.operating {
            None
        } else {
            Some(
                store::firm_secrets::stripe_trust_route(store, &matter)
                    .await
                    .map_err(|_| InvoiceGenerationError::StripeUnavailable)?
                    .ok_or(InvoiceGenerationError::StripeUnavailable)?,
            )
        };
        let kind = route.as_ref().map_or(
            store::firm_secrets::IntegrationSecretKind::StripeOperatingAppKey,
            store::firm_secrets::TrustRoute::credential_kind,
        );
        let key = billing_api::stripe_credential(store, kms.as_ref(), firm, kind)
            .await?
            .ok_or(InvoiceGenerationError::StripeUnavailable)?;
        let stripe = billing_api::stripe_client(&key, route.as_ref()).await?;
        let account = stripe.account_id().await?;
        let id = input.external_id.trim();
        if matter_invoices::for_stripe_account(&account, id)
            .await?
            .is_some_and(|row| row.project_id != project)
        {
            return Err(MatterInvoiceError::Conflict("Stripe invoice identity").into());
        }
        let snapshot = stripe.invoice_snapshot(id).await?;
        if !matches!(snapshot.status.as_str(), "open" | "paid") {
            return Err(InvoiceError::Invalid("select an issued Stripe invoice"));
        }
        let record = matter_invoices::NewRecord {
            source: Source::Stripe,
            external_id: id.to_owned(),
            amount_cents: snapshot.total,
            currency: "USD".into(),
            status: Status::Sent,
            reference: Some(billing_api::matter_reference(&matter.code)),
            issued_on: None,
            due_on: None,
            payer: None,
            memo: None,
            client_visible: false,
            receipt_document_id: None,
        };
        let invoice =
            matter_invoices::record_verified_stripe(project, actor, &record, &account).await?;
        crate::stripe_invoice_webhook::apply_snapshot(&stripe, &invoice, &snapshot, false, false)
            .await?;
        Ok(matter_invoices::find(project, invoice.id)
            .await?
            .ok_or(MatterInvoiceError::NotFound)?)
    }
    .await;
    Ok(reply(result, true, "import_stripe", project))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(value: serde_json::Value) -> DraftInput {
        serde_json::from_value(value).unwrap()
    }

    fn composed(input: &DraftInput) -> Result<(Vec<InvoiceLine>, i64), InvoiceError> {
        compose(&input.lines, input.discount.as_ref(), input.credit.as_ref())
    }

    #[test]
    fn discounts_write_offs_and_credits_are_reasoned_lines() {
        let request = Uuid::nil();
        let (lines, total) = composed(&input(serde_json::json!({
            "request_id": request,
            "lines": [
                {"description": "Retainer", "unit_amount_cents": 150_000},
                {"description": "Consultation", "unit_amount_cents": 20_000,
                 "discount": {"percent_bps": 10_000, "reason": "Courtesy"}},
                {"description": "Filing prep", "quantity": 2, "unit_amount_cents": 5_000,
                 "discount": {"amount_cents": 1_000, "reason": "Returning client"}},
            ],
            "discount": {"percent_bps": 1_000, "reason": "Referral"},
            "credit": {"payment_id": Uuid::nil(), "amount_cents": 50_000, "reason": "Deposit received 2026-11-01"},
        })))
        .unwrap();
        let described: Vec<_> = lines
            .iter()
            .map(|line| (line.description.as_str(), line.unit_amount_cents))
            .collect();
        assert_eq!(
            described,
            [
                ("Retainer", 150_000),
                ("Consultation", 20_000),
                ("Write-off: Consultation — Courtesy", -20_000),
                ("Filing prep (2 × $50.00)", 10_000),
                ("Discount: Filing prep — Returning client", -1_000),
                ("Discount — Referral", -15_900),
                (
                    "Credit already received — Deposit received 2026-11-01",
                    -50_000
                ),
            ]
        );
        assert_eq!(total, 93_100);
    }

    #[test]
    fn a_zero_balance_is_allowed_and_a_negative_one_or_unreasoned_discount_is_not() {
        let base = |extra: serde_json::Value| {
            let mut value = serde_json::json!({
                "request_id": Uuid::nil(),
                "lines": [{"description": "Advice", "unit_amount_cents": 10_000}],
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            composed(&input(value))
        };
        assert_eq!(
            base(
                serde_json::json!({"credit": {"payment_id": Uuid::nil(), "amount_cents": 10_000, "reason": "Paid at consult"}})
            )
            .unwrap()
            .1,
            0
        );
        assert!(base(
            serde_json::json!({"credit": {"payment_id": Uuid::nil(), "amount_cents": 10_001, "reason": "Too much"}})
        )
        .is_err());
        assert!(
            base(serde_json::json!({"discount": {"percent_bps": 500, "reason": " "}})).is_err()
        );
        assert!(
            base(serde_json::json!({"discount": {"percent_bps": 10_001, "reason": "x"}})).is_err()
        );
    }

    #[test]
    fn terms_set_the_due_date() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 27).unwrap();
        let with = |extra: serde_json::Value| {
            let mut value = serde_json::json!({"request_id": Uuid::nil(), "lines": []});
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            {
                let input = input(value);
                due_on(input.due_on, input.terms, today)
            }
        };
        assert_eq!(with(serde_json::json!({})).unwrap(), today);
        assert_eq!(
            with(serde_json::json!({"terms": "net_30"})).unwrap(),
            today + chrono::Days::new(30)
        );
        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        assert_eq!(with(serde_json::json!({"due_on": day})).unwrap(), day);
        assert!(with(serde_json::json!({"due_on": "2026-11-01"})).is_err());
        assert!(with(serde_json::json!({"due_on": day, "terms": "net_15"})).is_err());
        assert_eq!(
            with(serde_json::json!({"terms": "net_15"})).unwrap(),
            today + chrono::Days::new(15)
        );
    }

    #[allow(clippy::needless_pass_by_value)]
    fn base_input(extra: serde_json::Value) -> DraftInput {
        let mut value = serde_json::json!({
            "request_id": Uuid::nil(),
            "lines": [{"description": "Advice", "unit_amount_cents": 10_000}],
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        input(value)
    }

    #[test]
    fn a_draft_rejects_a_bad_line_discount_credit_or_memo() {
        let rejected = |extra: serde_json::Value, message: &str| {
            let err = composed(&base_input(extra)).unwrap_err();
            assert_eq!(err.to_string(), message, "{err}");
        };
        rejected(
            serde_json::json!({"lines": []}),
            "an invoice has 1 to 100 lines",
        );
        let mut many = Vec::new();
        for _ in 0..101 {
            many.push(serde_json::json!({"description": "Line", "unit_amount_cents": 100}));
        }
        rejected(
            serde_json::json!({"lines": many}),
            "an invoice has 1 to 100 lines",
        );
        for line in [
            serde_json::json!({"description": " ", "unit_amount_cents": 100}),
            serde_json::json!({"description": "a".repeat(501), "unit_amount_cents": 100}),
            serde_json::json!({"description": "Line", "quantity": 0, "unit_amount_cents": 100}),
            serde_json::json!({"description": "Line", "quantity": 10_001, "unit_amount_cents": 100}),
            serde_json::json!({"description": "Line", "unit_amount_cents": 0}),
            serde_json::json!({"description": "Line", "unit_amount_cents": 100_000_001}),
        ] {
            rejected(
                serde_json::json!({"lines": [line]}),
                "a line has a description, a quantity of 1 to 10,000, and a unit price above $0",
            );
        }
        let discount =
            "a discount is a percent from 0.01% to 100% or an amount up to what it discounts";
        for extra in [
            serde_json::json!({"discount": {"percent_bps": 0, "reason": "x"}}),
            serde_json::json!({"discount": {"amount_cents": 0, "reason": "x"}}),
            serde_json::json!({"discount": {"amount_cents": 10_001, "reason": "x"}}),
            serde_json::json!({"discount": {"percent_bps": 100, "amount_cents": 100, "reason": "x"}}),
        ] {
            rejected(extra, discount);
        }
        rejected(
            serde_json::json!({"discount": {"percent_bps": 100, "reason": "a".repeat(301)}}),
            "a discount or credit needs a reason of 1 to 300 characters",
        );
        let (lines, total) = composed(&base_input(serde_json::json!({
            "lines": [{"description": "Filing", "quantity": 2, "unit_amount_cents": 150}],
            "discount": {"amount_cents": 100, "reason": "a".repeat(300)}
        })))
        .unwrap();
        assert_eq!(lines[0].description, "Filing (2 × $1.50)");
        assert_eq!(total, 200);
        rejected(
            serde_json::json!({"credit": {"amount_cents": 100, "reason": "x"}}),
            "Select one payment or cleared trust transfer",
        );
        rejected(
            serde_json::json!({"credit": {"payment_id": Uuid::nil(), "transfer_entry_id": Uuid::nil(), "amount_cents": 100, "reason": "x"}}),
            "Select one payment or cleared trust transfer",
        );
        rejected(
            serde_json::json!({"credit": {"payment_id": Uuid::nil(), "amount_cents": 0, "reason": "x"}}),
            "a credit is above $0 and no more than the balance",
        );
        rejected(
            serde_json::json!({"credit": {"payment_id": Uuid::nil(), "amount_cents": 10_001, "reason": "x"}}),
            "a credit is above $0 and no more than the balance",
        );
        rejected(
            serde_json::json!({"credit": {"payment_id": Uuid::nil(), "amount_cents": 100, "reason": " "}}),
            "a discount or credit needs a reason of 1 to 300 characters",
        );

        assert!(memo(base_input(serde_json::json!({})).memo.as_deref())
            .unwrap()
            .is_none());
        assert!(memo(
            base_input(serde_json::json!({"memo": "  "}))
                .memo
                .as_deref()
        )
        .unwrap()
        .is_none());
        assert_eq!(
            memo(
                base_input(serde_json::json!({"memo": " Please pay "}))
                    .memo
                    .as_deref()
            )
            .unwrap(),
            Some("Please pay")
        );
        assert!(matches!(
            memo(
                base_input(serde_json::json!({"memo": "m".repeat(1001)}))
                    .memo
                    .as_deref()
            ),
            Err(InvoiceError::Invalid(_))
        ));
    }

    fn route() -> store::firm_secrets::TrustRoute {
        serde_json::from_value(serde_json::json!({
            "firm": Uuid::nil(),
            "state": "NV",
            "account": "acct_Nevada"
        }))
        .unwrap()
    }

    fn sample_invoice(destination_name: &str) -> MatterInvoice {
        let now = Utc::now();
        MatterInvoice {
            id: Uuid::now_v7(),
            project_id: Uuid::now_v7(),
            source: Source::Stripe,
            external_id: Some("in_sample".into()),
            reference: "INV".into(),
            status: Status::Draft,
            amount_cents: 10_000,
            amount_paid_cents: 0,
            carried_payment_cents: 0,
            clearing_cents: 0,
            replacement_state: None,
            currency: "USD".into(),
            issued_on: None,
            due_on: None,
            payer: None,
            memo: None,
            status_reason: None,
            client_visible: false,
            invoice_document_id: None,
            invoice_number: None,
            stripe_account_id: Some("acct_Nevada".into()),
            destination: Some(destination_name.to_string()),
            inserted_at: now,
            updated_at: now,
        }
    }

    /// An IOLTA invoice is paid by ACH only: a new or repeated request for a card is refused, and a stored one is
    /// ignored when the invoice is sent.
    #[test]
    fn only_an_operating_invoice_takes_a_card() {
        let ach_only = |result: Result<_, InvoiceError>| matches!(result, Err(InvoiceError::Invalid(why)) if why.contains("ACH only"));
        let unset = base_input(serde_json::json!({"allow_card": true}));
        let trust = base_input(serde_json::json!({"allow_card": true, "account": "trust"}));
        let operating = base_input(serde_json::json!({"allow_card": true, "account": "operating"}));
        assert!(ach_only(destination(None, &unset, Some(route()))));
        assert!(ach_only(destination(None, &trust, Some(route()))));
        assert!(ach_only(destination(
            Some(&sample_invoice("trust")),
            &operating,
            Some(route())
        )));
        assert!(destination(None, &operating, Some(route())).is_ok());

        let card = draft_composition(&operating, &[], None);
        assert!(allows_card(&card));
        let plain = draft_composition(&base_input(serde_json::json!({})), &[], None);
        assert!(
            plain.get("allow_card").is_none(),
            "earlier drafts still replay"
        );
        assert!(!allows_card(&plain));
        for (account, allow_card, expected) in [
            ("operating", true, PaymentMethods::AchOrCard),
            ("operating", false, PaymentMethods::AchOnly),
            ("trust", true, PaymentMethods::AchOnly),
        ] {
            assert_eq!(
                payment_methods(&sample_invoice(account), allow_card),
                expected
            );
        }
    }

    #[test]
    fn destination_keeps_a_frozen_account_and_refuses_a_mismatched_reason() {
        let trust = base_input(serde_json::json!({"account": "trust"}));
        let operating = base_input(serde_json::json!({
            "account": "operating",
            "operating_reason": "Earned fees for finished work"
        }));
        let with_reason = base_input(
            serde_json::json!({"account": "trust", "operating_reason": "not operating"}),
        );
        assert!(destination(None, &with_reason, Some(route())).is_err());
        // Unset, a work invoice collects into the state IOLTA; with no route it is refused, never Operating.
        let (chosen, request) =
            destination(None, &base_input(serde_json::json!({})), Some(route())).unwrap();
        assert!(chosen.is_some());
        assert!(request.is_none());
        assert!(destination(None, &base_input(serde_json::json!({})), None).is_err());
        let (chosen, request) = destination(
            None,
            &base_input(serde_json::json!({"account": "operating"})),
            Some(route()),
        )
        .unwrap();
        assert!(chosen.is_none(), "an explicit Operating exception");
        assert_eq!(request.unwrap().reason, invoice_destinations::EARNED_WORK);
        // An advance is unearned, so unset it collects into trust.
        let (chosen, request) = destination(
            None,
            &base_input(serde_json::json!({"advance": true})),
            Some(route()),
        )
        .unwrap();
        assert!(chosen.is_some());
        assert!(request.is_none());
        let (chosen, request) = destination(None, &trust, Some(route())).unwrap();
        assert!(chosen.is_some());
        assert!(request.is_none());
        assert!(destination(None, &trust, None).is_err());
        // Any firm lawyer on the matter may approve Operating; the approval records who.
        let (chosen, request) = destination(None, &operating, None).unwrap();
        assert!(chosen.is_none());
        assert!(request.is_some());
        let advance = base_input(serde_json::json!({
            "account": "operating",
            "advance": true,
            "operating_reason": "Retainer"
        }));
        assert!(matches!(
            destination(None, &advance, Some(route())),
            Err(InvoiceError::Destination(DestinationError::NotEligible))
        ));
        let existing = sample_invoice("operating");
        let (chosen, _) = destination(Some(&existing), &operating, Some(route())).unwrap();
        assert!(chosen.is_none());
        let existing = sample_invoice("trust");
        assert!(destination(Some(&existing), &trust, Some(route()))
            .unwrap()
            .0
            .is_some());
        assert!(matches!(
            destination(Some(&existing), &trust, None),
            Err(InvoiceError::Destination(
                DestinationError::TrustRouteMissing
            ))
        ));
    }

    #[test]
    fn refusals_use_the_status_for_each_failure() {
        let cases = [
            (
                InvoiceError::Invalid("no"),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                InvoiceError::Ledger(MatterInvoiceError::Invalid("no")),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                InvoiceError::Destination(DestinationError::TrustRouteMissing),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                InvoiceError::Destination(DestinationError::NotEligible),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                InvoiceError::Destination(DestinationError::Invalid("no")),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                InvoiceError::Destination(DestinationError::NotResponsibleLawyer),
                StatusCode::FORBIDDEN,
            ),
            (
                InvoiceError::Ledger(MatterInvoiceError::NotFound),
                StatusCode::NOT_FOUND,
            ),
            (InvoiceError::DestinationChanged, StatusCode::CONFLICT),
            (
                InvoiceError::Ledger(MatterInvoiceError::Conflict("invoice")),
                StatusCode::CONFLICT,
            ),
            (
                InvoiceError::Generation(InvoiceGenerationError::NoMatter),
                StatusCode::NOT_FOUND,
            ),
            (
                InvoiceError::Generation(InvoiceGenerationError::StripeUnavailable),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                InvoiceError::Billing(crate::billing::BillingError::Provider("down".into())),
                StatusCode::BAD_GATEWAY,
            ),
            (
                InvoiceError::Destination(DestinationError::Database(sqlx::Error::RowNotFound)),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                store::projects::ProjectStoreError::CodeTaken.into(),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                InvoiceError::Ledger(MatterInvoiceError::Projects(
                    store::projects::ProjectStoreError::CodeTaken,
                )),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ];
        for (error, status) in cases {
            assert_eq!(
                refusal(&error, "op", Uuid::nil()).status(),
                status,
                "the refusal status matches the error"
            );
        }
        let created = reply::<u8>(Ok(1), true, "op", Uuid::nil());
        assert_eq!(created.status(), StatusCode::CREATED);
        let ok = reply::<u8>(Ok(1), false, "op", Uuid::nil());
        assert_eq!(ok.status(), StatusCode::OK);
        let lines = vec![line("Advice".into(), 10_000)];
        let preview = ReplacementPreview {
            original_invoice_id: Uuid::nil(),
            original_total_cents: 10_000,
            carried_cents: 4_000,
            replacement_due_cents: 6_000,
        };
        let composition = draft_composition(
            &base_input(serde_json::json!({
                "credit": {"payment_id": Uuid::nil(), "amount_cents": 1, "reason": "deposit"}
            })),
            &lines,
            Some(&preview),
        );
        assert_eq!(composition["carried_cents"], 4_000);
        assert!(composition.get("credit").is_some());
        assert!(
            draft_composition(&base_input(serde_json::json!({})), &lines, None)
                .get("credit")
                .is_none()
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn replacement_preview_keeps_the_original_total() {
        let mut lines = vec![line("Advice".into(), 10_000)];
        let mut total = 10_000;
        let credited = base_input(serde_json::json!({
            "replaces_invoice_id": Uuid::nil(),
            "credit": {"payment_id": Uuid::nil(), "amount_cents": 1, "reason": "deposit"}
        }));
        assert!(
            replacement_preview(Uuid::nil(), &credited, &mut lines, &mut total)
                .await
                .is_err()
        );
        let coupon = base_input(serde_json::json!({
            "replaces_invoice_id": Uuid::nil(),
            "coupon": "SAVE"
        }));
        let advance = base_input(serde_json::json!({
            "replaces_invoice_id": Uuid::nil(),
            "advance": true
        }));
        assert!(
            replacement_preview(Uuid::nil(), &coupon, &mut lines, &mut total)
                .await
                .is_err()
        );
        assert!(
            replacement_preview(Uuid::nil(), &advance, &mut lines, &mut total)
                .await
                .is_err()
        );
        assert!(replacement_preview(
            Uuid::nil(),
            &base_input(serde_json::json!({})),
            &mut lines,
            &mut total
        )
        .await
        .unwrap()
        .is_none());
        store::test_support::with_postgres(async {
            let mut lines = vec![line("Advice".into(), 10_000)];
            let mut total = 10_000;
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let project = store::test_support::seed_project(&db, "replacement").await;
            let missing = base_input(serde_json::json!({"replaces_invoice_id": Uuid::now_v7()}));
            assert!(matches!(
                replacement_preview(project.id, &missing, &mut lines, &mut total)
                    .await
                    .unwrap_err(),
                InvoiceError::Ledger(MatterInvoiceError::NotFound)
            ));
            let original = matter_invoices::record(
                project.id,
                None,
                &matter_invoices::NewRecord {
                    source: Source::Check,
                    external_id: "check-1".into(),
                    amount_cents: 10_000,
                    currency: "USD".into(),
                    status: Status::Sent,
                    reference: None,
                    issued_on: None,
                    due_on: None,
                    payer: None,
                    memo: None,
                    client_visible: false,
                    receipt_document_id: None,
                },
            )
            .await
            .unwrap();
            let mut total = 9_000;
            let wrong = base_input(serde_json::json!({"replaces_invoice_id": original.id}));
            assert!(
                replacement_preview(project.id, &wrong, &mut lines, &mut total)
                    .await
                    .is_err()
            );
            let mut total = 10_000;
            matter_invoices::record_payment(
                project.id,
                original.id,
                None,
                &matter_invoices::NewPayment {
                    amount_cents: 4_000,
                    received_on: Utc::now().date_naive(),
                    source: Source::Check,
                    external_id: None,
                    payer: None,
                    memo: Some("consult".into()),
                    client_visible: true,
                },
            )
            .await
            .unwrap();
            let preview = replacement_preview(
                project.id,
                &base_input(serde_json::json!({"replaces_invoice_id": original.id})),
                &mut lines,
                &mut total,
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(preview.carried_cents, 4_000);
            assert_eq!(preview.replacement_due_cents, 6_000);
            assert_eq!(total, 6_000);
        })
        .await;
    }

    async fn api_state(db: store::application_store::ApplicationStore) -> ApiState {
        let app = crate::test_support::app_state(db).await;
        ApiState {
            jev: None,
            application_store: app.application_store,
            email: app.email,
            bootstrap_owner_email: app.bootstrap_owner_email,
            bootstrap_company: "Synthetic Firm".into(),
            questionnaire_runtime: app.questionnaire_runtime,
            storage: app.storage,
            workflow_runtime: app.workflow_runtime,
            assets_storage: app.assets_storage,
            forms_registry: app.forms_registry,
            signature_provider: app.signature_provider,
            contract_reviewer: app.contract_reviewer,
            integration_providers: app.integration_providers,
            billing_provider: app.billing_provider,
            canonical_base_url: None,
        }
    }

    fn lawyer(person: Option<Uuid>) -> LawyerSession {
        let mut session =
            crate::session::SessionData::fresh("lawyer", store::persons::Role::Lawyer);
        session.person_id = person;
        LawyerSession(session)
    }

    async fn participants() -> (ApiState, Uuid, Uuid, Uuid) {
        let db = store::application_store::ApplicationStore::uninitialized();
        store::test_support::seed_compiled_brands_postgres(&db).await;
        let project = store::test_support::seed_project(&db, "invoice commands").await;
        let lawyer = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Responsible Lawyer",
                "invoice-lawyer@example.com",
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        let associate = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Associate",
                "invoice-associate@example.com",
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        store::participation::add_participant(
            &db,
            &store::participation::AddParticipantCommand {
                project_id: project.id,
                person_id: lawyer.id,
                dri: store::participation::DriRequest::Designate(store::projects::DriSide::Lawyer),
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
        store::participation::add_participant(
            &db,
            &store::participation::AddParticipantCommand {
                project_id: project.id,
                person_id: associate.id,
                dri: store::participation::DriRequest::Unchanged,
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
        (
            api_state(db.clone()).await,
            project.id,
            lawyer.id,
            associate.id,
        )
    }

    fn kms() -> Extension<Arc<dyn cloud::RuntimeKms>> {
        Extension(Arc::new(cloud::NoRuntimeKms))
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn invoice_pdf_attachment_requires_matching_issued_invoice_and_shared_document() {
        store::test_support::with_postgres(async {
            let (state, project, lawyer_id, _) = participants().await;
            let db = &state.application_store;
            let other = store::test_support::seed_project(db, "other-invoice").await;
            let invoice = matter_invoices::record(
                project,
                Some(lawyer_id),
                &serde_json::from_value(serde_json::json!({
                    "source": "check", "external_id": "check-42", "amount_cents": 12500,
                    "currency": "CAD", "status": "paid", "client_visible": true,
                }))
                .unwrap(),
            )
            .await
            .unwrap();
            let mut valid = None;
            let mut valid_key = None;
            for (project_id, kind, visibility) in [
                (other.id, "invoice", "client"),
                (project, "invoice", "internal"),
                (project, "receipt", "client"),
                (project, "invoice", "client"),
            ] {
                let pdf = store::documents::ingest_bytes(
                    db,
                    &state.storage,
                    &store::documents::IngestArgs {
                        project_id,
                        kind,
                        visibility,
                        source: "upload",
                        filename: "INV-42.pdf",
                        content_type: "application/pdf",
                        description: None,
                        secondary_storage_key: None,
                    },
                    b"%PDF-1.7\nInvoice INV-42\nCAD 125.00",
                )
                .await
                .unwrap();
                let input = |amount_cents, currency: &str| matter_invoices::AttachInvoicePdf {
                    document_id: pdf.asset_id,
                    invoice_number: "INV-42".into(),
                    amount_cents,
                    currency: currency.into(),
                };
                let attach = |input| {
                    attach_pdf(
                        State(state.clone()),
                        lawyer(Some(lawyer_id)),
                        Path((project, invoice.id)),
                        Json(input),
                    )
                };
                if project_id != project || kind != "invoice" || visibility != "client" {
                    assert_eq!(
                        attach(input(12500, "CAD")).await.unwrap().status(),
                        StatusCode::UNPROCESSABLE_ENTITY
                    );
                } else {
                    for (amount, currency) in [(12501, "CAD"), (12500, "USD")] {
                        assert_eq!(
                            attach(input(amount, currency)).await.unwrap().status(),
                            StatusCode::UNPROCESSABLE_ENTITY
                        );
                    }
                    assert_eq!(
                        attach(input(12500, "CAD")).await.unwrap().status(),
                        StatusCode::OK
                    );
                    assert_eq!(
                        attach(input(12500, "CAD")).await.unwrap().status(),
                        StatusCode::OK
                    );
                    valid = Some(pdf.asset_id);
                    valid_key = Some(pdf.storage_key);
                }
            }
            let stored = matter_invoices::find(project, invoice.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.invoice_number.as_deref(), Some("INV-42"));
            assert_eq!(stored.invoice_document_id, valid);
            assert_eq!(
                matter_invoices::invoice_pdf_storage_key(&stored)
                    .await
                    .unwrap(),
                valid_key,
            );

            matter_invoices::record(
                project,
                Some(lawyer_id),
                &serde_json::from_value(serde_json::json!({
                    "source": "check", "external_id": "check-43", "amount_cents": 9500,
                    "status": "paid", "receipt_document_id": valid.unwrap(),
                }))
                .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(
                matter_invoices::invoice_pdf_storage_key(&stored)
                    .await
                    .unwrap(),
                None
            );
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn invoice_commands_read_record_and_refuse() {
        store::test_support::with_postgres(async {
            let (state, project, lawyer_id, associate_id) = participants().await;
            let err = list(State(state.clone()), lawyer(None), Path(project))
                .await
                .unwrap_err();
            assert!(matches!(err, ApiError::Forbidden));
            let outsider = store::persons::create(
                &state.application_store,
                &store::persons::NewPerson::with_role(
                    "Outsider",
                    "invoice-outsider@example.com",
                    store::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            let err = list(
                State(state.clone()),
                lawyer(Some(outsider.id)),
                Path(project),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ApiError::NotFound));

            let listed = list(State(state.clone()), lawyer(Some(lawyer_id)), Path(project))
                .await
                .unwrap();
            assert_eq!(listed.status(), StatusCode::OK);

            let err = stripe_invoice(project, Uuid::now_v7()).await.unwrap_err();
            assert!(matches!(
                err,
                InvoiceError::Ledger(MatterInvoiceError::NotFound)
            ));
            let check = matter_invoices::record(
                project,
                Some(lawyer_id),
                &matter_invoices::NewRecord {
                    source: Source::Check,
                    external_id: "check-9".into(),
                    amount_cents: 5_000,
                    currency: "USD".into(),
                    status: Status::Draft,
                    reference: None,
                    issued_on: None,
                    due_on: None,
                    payer: None,
                    memo: None,
                    client_visible: false,
                    receipt_document_id: None,
                },
            )
            .await
            .unwrap();
            assert!(matches!(
                stripe_invoice(project, check.id).await.unwrap_err(),
                InvoiceError::Invalid(_)
            ));
            let stripe = matter_invoices::record(
                project,
                Some(lawyer_id),
                &matter_invoices::NewRecord {
                    source: Source::Stripe,
                    external_id: "in_command".into(),
                    amount_cents: 5_000,
                    currency: "USD".into(),
                    status: Status::Draft,
                    reference: None,
                    issued_on: None,
                    due_on: None,
                    payer: None,
                    memo: None,
                    client_visible: false,
                    receipt_document_id: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                stripe_invoice(project, stripe.id).await.unwrap().1,
                "in_command"
            );

            let missing = payments(
                State(state.clone()),
                lawyer(Some(associate_id)),
                Path((project, Uuid::now_v7())),
            )
            .await
            .unwrap();
            assert_eq!(missing.status(), StatusCode::NOT_FOUND);
            let listed_payments = payments(
                State(state.clone()),
                lawyer(Some(associate_id)),
                Path((project, check.id)),
            )
            .await
            .unwrap();
            assert_eq!(listed_payments.status(), StatusCode::OK);

            let bad_source = payment(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                Path((project, check.id)),
                Json(PaymentInput {
                    amount_cents: 100,
                    received_on: Utc::now().date_naive(),
                    source: Source::Stripe,
                    external_id: None,
                    payer: None,
                    reason: "stripe".into(),
                }),
            )
            .await
            .unwrap();
            assert_eq!(bad_source.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let blank = payment(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                Path((project, check.id)),
                Json(PaymentInput {
                    amount_cents: 100,
                    received_on: Utc::now().date_naive(),
                    source: Source::Check,
                    external_id: None,
                    payer: None,
                    reason: " ".into(),
                }),
            )
            .await
            .unwrap();
            assert_eq!(blank.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let paid = payment(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                Path((project, check.id)),
                Json(PaymentInput {
                    amount_cents: 100,
                    received_on: Utc::now().date_naive(),
                    source: Source::Check,
                    external_id: Some("chk".into()),
                    payer: Some("Client".into()),
                    reason: "Paid at the consult".into(),
                }),
            )
            .await
            .unwrap();
            assert_eq!(paid.status(), StatusCode::CREATED);

            let recorded = record(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                Path(project),
                Json(matter_invoices::NewRecord {
                    source: Source::Wire,
                    external_id: "wire-1".into(),
                    amount_cents: 2_000,
                    currency: "USD".into(),
                    status: Status::Sent,
                    reference: None,
                    issued_on: None,
                    due_on: None,
                    payer: None,
                    memo: None,
                    client_visible: false,
                    receipt_document_id: None,
                }),
            )
            .await
            .unwrap();
            assert_eq!(recorded.status(), StatusCode::CREATED);

            let err = close(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                kms(),
                Path((project, check.id, "archive".into())),
                Json(CloseInput {
                    reason: "done".into(),
                }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ApiError::NotFound));
            let blank_reason = close(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                kms(),
                Path((project, check.id, "void".into())),
                Json(CloseInput { reason: " ".into() }),
            )
            .await
            .unwrap();
            assert_eq!(blank_reason.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let voided = close(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                kms(),
                Path((project, check.id, "void".into())),
                Json(CloseInput {
                    reason: "Issued in error".into(),
                }),
            )
            .await
            .unwrap();
            assert_eq!(voided.status(), StatusCode::OK);

            let send_missing = send(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                kms(),
                None,
                Path((project, Uuid::now_v7())),
            )
            .await
            .unwrap();
            assert_eq!(send_missing.status(), StatusCode::NOT_FOUND);
            let send_check = send(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                kms(),
                None,
                Path((project, check.id)),
            )
            .await
            .unwrap();
            assert_eq!(send_check.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let send_stripe = send(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                kms(),
                None,
                Path((project, stripe.id)),
            )
            .await
            .unwrap();
            assert_eq!(send_stripe.status(), StatusCode::SERVICE_UNAVAILABLE);

            matter_invoices::set_status(project, stripe.id, Status::Sent, None)
                .await
                .unwrap();
            let provider = close(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                kms(),
                Path((project, stripe.id, "uncollectible".into())),
                Json(CloseInput {
                    reason: "Uncollectible after notice".into(),
                }),
            )
            .await
            .unwrap();
            assert_eq!(provider.status(), StatusCode::SERVICE_UNAVAILABLE);

            let refused = approve_replacement(
                State(state.clone()),
                lawyer(Some(associate_id)),
                Path((project, stripe.id)),
                Json(ReplacementApproval {
                    original_inactive: true,
                }),
            )
            .await
            .unwrap();
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
            let missing_replacement = approve_replacement(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                Path((project, stripe.id)),
                Json(ReplacementApproval {
                    original_inactive: false,
                }),
            )
            .await
            .unwrap();
            assert_eq!(missing_replacement.status(), StatusCode::NOT_FOUND);

            let imported = import_stripe(
                State(state.clone()),
                lawyer(Some(lawyer_id)),
                kms(),
                Path(project),
                Json(StripeImport {
                    external_id: " in_import ".into(),
                    operating: true,
                }),
            )
            .await
            .unwrap();
            assert_eq!(imported.status(), StatusCode::SERVICE_UNAVAILABLE);

            let mut key = None;
            let err = client_for(
                &state.application_store,
                &cloud::NoRuntimeKms,
                &mut key,
                Uuid::now_v7(),
                &sample_invoice("trust"),
            )
            .await
            .err()
            .expect("expected error");
            assert!(matches!(
                err,
                InvoiceError::Generation(InvoiceGenerationError::NoMatter)
            ));
            let err = client_for(
                &state.application_store,
                &cloud::NoRuntimeKms,
                &mut key,
                project,
                &sample_invoice("trust"),
            )
            .await
            .err()
            .expect("expected error");
            assert!(matches!(
                err,
                InvoiceError::Generation(InvoiceGenerationError::StripeUnavailable)
            ));

            let app = crate::test_support::app_state(state.application_store.clone()).await;
            let err = draft(
                &state,
                app.runtime_kms.as_ref(),
                project,
                lawyer_id,
                &base_input(serde_json::json!({"lines": []})),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, InvoiceError::Invalid(_)));
        })
        .await;
    }

    /// Runs Stripe in sandbox mode against a local stand-in for one test.
    fn stripe_base(uri: &str) -> crate::test_support::ScopedEnv {
        crate::test_support::ScopedEnv::set(&[
            ("NAVIGATOR_ENVIRONMENT", "dev"),
            ("NAVIGATOR_STRIPE_API_BASE", uri),
        ])
    }

    static STRIPE_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// A matter on a Firm whose Operating Stripe key is stored, with its responsible lawyer.
    async fn stripe_matter() -> (
        ApiState,
        Extension<Arc<dyn cloud::RuntimeKms>>,
        Uuid,
        Uuid,
        Uuid,
    ) {
        let db = store::application_store::ApplicationStore::uninitialized();
        store::test_support::seed_compiled_brands_postgres(&db).await;
        let firm = store::firms::firm_id_for_brand_key(&db, store::firms::CLOSED_BRAND_KEYS[0])
            .await
            .unwrap()
            .unwrap();
        let project = store::test_support::seed_project_on_firm(&db, Some(firm), "stripe drafts")
            .await
            .id;
        let lawyer = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Drafting Lawyer",
                "draft-lawyer@example.com",
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap()
        .id;
        store::participation::add_participant(
            &db,
            &store::participation::AddParticipantCommand {
                project_id: project,
                person_id: lawyer,
                dri: store::participation::DriRequest::Designate(store::projects::DriSide::Lawyer),
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
        let dri = store::firms::memberships_for_firm(&db, firm)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.is_dri && row.membership == store::firms::FirmMembership::Admin)
            .unwrap();
        let kms = cloud::FakeKms::new("matter-invoice-drafts");
        store::firm_secrets::put(
            &db,
            store::firm_secrets::SecretPutRequest {
                actor_role: store::persons::Role::Admin,
                actor_person_id: Some(dri.person_id),
                firm_id: firm,
                provider: store::firm_secrets::IntegrationProvider::Stripe,
                kind: store::firm_secrets::IntegrationSecretKind::stripe(
                    model::stripe_keys::Account::Operating,
                    model::stripe_keys::KeyKind::Secret,
                ),
                value: &["sk_test_", "matterdrafts"].concat(),
            },
            &kms,
        )
        .await
        .unwrap();
        (
            api_state(db).await,
            Extension(Arc::new(kms)),
            project,
            firm,
            lawyer,
        )
    }

    /// A Navigator-composed Operating draft attached to the Stripe invoice `external_id`.
    async fn operating_draft(project: Uuid, firm: Uuid, lawyer: Uuid, external_id: &str) -> Uuid {
        let today = Utc::now().date_naive();
        let plan = matter_invoices::DraftPlan {
            project_id: project,
            request_id: Uuid::now_v7(),
            reference: format!("Draft {external_id}"),
            amount_cents: 2_500,
            currency: "USD".into(),
            issued_on: today,
            due_on: today,
            memo: None,
            composition: serde_json::json!({}),
            destination: "operating",
            trust_state: None,
            stripe_account_id: "acct_sample".into(),
            destination_approval_id: None,
            billed_person_id: lawyer,
            created_by: lawyer,
        };
        let pending = matter_invoices::insert_pending_operating(
            &plan,
            firm,
            invoice_destinations::EARNED_WORK,
            "digest",
        )
        .await
        .unwrap();
        matter_invoices::attach_stripe(project, pending.id, external_id)
            .await
            .unwrap()
            .id
    }

    fn stripe_invoice_body(id: &str, status: &str, total: i64) -> serde_json::Value {
        serde_json::json!({
            "id": id, "livemode": false, "status": status, "currency": "usd",
            "total": total, "amount_paid": 0
        })
    }

    async fn mount(
        server: &wiremock::MockServer,
        method: &str,
        path: &str,
        status: u16,
        body: serde_json::Value,
    ) {
        wiremock::Mock::given(wiremock::matchers::method(method))
            .and(wiremock::matchers::path(path))
            .respond_with(wiremock::ResponseTemplate::new(status).set_body_json(body))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn a_sent_stripe_invoice_names_its_finalized_pdf_for_the_client() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            mount(
                &server,
                "GET",
                "/v1/account",
                200,
                serde_json::json!({"id": "acct_sample"}),
            )
            .await;
            let (state, Extension(kms), project, firm, lawyer) = stripe_matter().await;
            let mut finalized = stripe_invoice_body("in_pdf", "open", 2_500);
            finalized["number"] = "INV-PDF-1".into();
            finalized["invoice_pdf"] =
                "https://pay.stripe.com/invoice/acct_sample/in_pdf/pdf".into();
            mount(
                &server,
                "GET",
                "/v1/invoices/in_pdf",
                200,
                finalized.clone(),
            )
            .await;
            mount(&server, "POST", "/v1/invoices/in_pdf/send", 200, finalized).await;
            let mut admin =
                crate::expense_forms::tests::admin_state(state.application_store.clone()).await;
            admin.runtime_kms = kms.clone();
            let lookup = crate::client_invoice_pdf::lookup(admin.clone());

            let invoice = operating_draft(project, firm, lawyer, "in_pdf").await;
            let draft = matter_invoices::find(project, invoice)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (lookup.0)(draft).await,
                None,
                "a draft is not the client's yet"
            );
            let sent = send_invoice(&state.application_store, kms.as_ref(), project, invoice)
                .await
                .unwrap();
            assert!(sent.client_visible);
            assert_eq!((lookup.0)(sent.clone()).await.as_deref(), Some("INV-PDF-1"));
            // An unreachable PDF host is an outage.
            let _offline = crate::test_support::refuse_https();
            let unread = crate::client_invoice_pdf::resolve(&admin, &sent, true).await;
            assert_eq!(unread.err(), Some("Stripe invoice PDF lookup"));
            let mut mismatched = sent;
            mismatched.amount_cents += 1;
            assert_eq!(
                (lookup.0)(mismatched).await,
                None,
                "a Stripe total that differs from the ledger names no PDF"
            );
            let unnumbered = operating_draft(project, firm, lawyer, "in_unnumbered").await;
            let open = stripe_invoice_body("in_unnumbered", "open", 2_500);
            mount(&server, "GET", "/v1/invoices/in_unnumbered", 200, open).await;
            matter_invoices::set_status(project, unnumbered, Status::Sent, None)
                .await
                .unwrap();
            let mut unnumbered = matter_invoices::find(project, unnumbered)
                .await
                .unwrap()
                .unwrap();
            unnumbered.client_visible = true;
            let none = crate::client_invoice_pdf::resolve(&admin, &unnumbered, true).await;
            assert!(matches!(none, Ok(None)));
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn sending_reads_stripe_first_and_finishes_a_finalized_invoice() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            mount(
                &server,
                "GET",
                "/v1/account",
                200,
                serde_json::json!({"id": "acct_sample"}),
            )
            .await;
            let (state, Extension(kms), project, firm, lawyer) = stripe_matter().await;
            let store = &state.application_store;

            // Stripe no longer has the draft.
            let gone = operating_draft(project, firm, lawyer, "in_gone").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_gone",
                404,
                serde_json::json!({}),
            )
            .await;
            assert!(matches!(
                send_invoice(store, kms.as_ref(), project, gone)
                    .await
                    .unwrap_err(),
                InvoiceError::Invalid(_)
            ));

            // Stripe shows it settled: refused, to be refreshed instead.
            let settled = operating_draft(project, firm, lawyer, "in_settled").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_settled",
                200,
                stripe_invoice_body("in_settled", "paid", 2_500),
            )
            .await;
            assert!(matches!(
                send_invoice(store, kms.as_ref(), project, settled)
                    .await
                    .unwrap_err(),
                InvoiceError::Invalid(_)
            ));

            // A draft in Stripe is finalized and sent.
            let fresh = operating_draft(project, firm, lawyer, "in_fresh").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_fresh",
                200,
                stripe_invoice_body("in_fresh", "draft", 2_500),
            )
            .await;
            mount(
                &server,
                "POST",
                "/v1/invoices/in_fresh",
                200,
                stripe_invoice_body("in_fresh", "draft", 2_500),
            )
            .await;
            mount(
                &server,
                "POST",
                "/v1/invoices/in_fresh/finalize",
                200,
                stripe_invoice_body("in_fresh", "open", 2_500),
            )
            .await;
            mount(
                &server,
                "POST",
                "/v1/invoices/in_fresh/send",
                200,
                stripe_invoice_body("in_fresh", "open", 2_500),
            )
            .await;
            let sent = send_invoice(store, kms.as_ref(), project, fresh)
                .await
                .unwrap();
            assert_eq!(sent.status, Status::Sent);
            assert!(sent.client_visible);
            // Sent and shared, a repeat send changes nothing.
            assert_eq!(
                send_invoice(store, kms.as_ref(), project, fresh)
                    .await
                    .unwrap()
                    .status,
                Status::Sent
            );

            // Finalized in Stripe but never sent to the client: only the send step runs.
            let finalized = operating_draft(project, firm, lawyer, "in_finalized").await;
            matter_invoices::set_status(project, finalized, Status::Sent, None)
                .await
                .unwrap();
            mount(
                &server,
                "GET",
                "/v1/invoices/in_finalized",
                200,
                stripe_invoice_body("in_finalized", "open", 2_500),
            )
            .await;
            mount(
                &server,
                "POST",
                "/v1/invoices/in_finalized/send",
                200,
                stripe_invoice_body("in_finalized", "open", 2_500),
            )
            .await;
            let response = send(
                State(state.clone()),
                lawyer_session(lawyer),
                Extension(kms.clone()),
                None,
                Path((project, finalized)),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let stored = matter_invoices::find(project, finalized)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, Status::Sent);
            assert!(stored.client_visible);

            // An open invoice whose total differs from the ledger is not sent.
            let differs = operating_draft(project, firm, lawyer, "in_differs").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_differs",
                200,
                stripe_invoice_body("in_differs", "open", 9_999),
            )
            .await;
            assert!(matches!(
                send_invoice(store, kms.as_ref(), project, differs)
                    .await
                    .unwrap_err(),
                InvoiceError::Invalid(_)
            ));
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn durable_invoice_send_joins_requests_and_recovers_a_lost_stripe_response() {
        use sqlx::ConnectOptions;
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            mount(
                &server,
                "GET",
                "/v1/account",
                200,
                serde_json::json!({"id": "acct_sample"}),
            )
            .await;
            let (state, Extension(kms), project, firm, lawyer) = stripe_matter().await;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = dbos::DBOS::new(workflows::dbos_engine::config(
                url.as_str(),
                "invoice-dispatch",
            ));
            let workflow = dispatch::register(
                &dbos,
                store::application_store::ApplicationStore::from(pg.clone()),
                kms.clone(),
            )
            .unwrap();
            dbos.launch().await.unwrap();

            let draft = operating_draft(project, firm, lawyer, "in_durable_draft").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_durable_draft",
                200,
                stripe_invoice_body("in_durable_draft", "draft", 2_500),
            )
            .await;
            mount(
                &server,
                "POST",
                "/v1/invoices/in_durable_draft",
                200,
                stripe_invoice_body("in_durable_draft", "draft", 2_500),
            )
            .await;
            mount(
                &server,
                "POST",
                "/v1/invoices/in_durable_draft/finalize",
                200,
                stripe_invoice_body("in_durable_draft", "open", 2_500),
            )
            .await;
            wiremock::Mock::given(wiremock::matchers::method("POST"))
                .and(wiremock::matchers::path(
                    "/v1/invoices/in_durable_draft/send",
                ))
                .and(wiremock::matchers::header(
                    "Idempotency-Key",
                    format!("{draft}/send"),
                ))
                .respond_with(
                    wiremock::ResponseTemplate::new(200)
                        .set_delay(std::time::Duration::from_millis(200))
                        .set_body_json(stripe_invoice_body("in_durable_draft", "open", 2_500)),
                )
                .expect(1)
                .mount(&server)
                .await;

            let (a, b) = tokio::join!(
                send(
                    State(state.clone()),
                    lawyer_session(lawyer),
                    Extension(kms.clone()),
                    Some(Extension(workflow.clone())),
                    Path((project, draft))
                ),
                send(
                    State(state.clone()),
                    lawyer_session(lawyer),
                    Extension(kms.clone()),
                    Some(Extension(workflow.clone())),
                    Path((project, draft))
                ),
            );
            assert_eq!(a.unwrap().status(), StatusCode::OK);
            assert_eq!(b.unwrap().status(), StatusCode::OK);

            // Stripe already emailed this invoice, but the local checkpoint and
            // publication did not survive the lost response.
            let interrupted = operating_draft(project, firm, lawyer, "in_lost_response").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_lost_response",
                200,
                stripe_invoice_body("in_lost_response", "open", 2_500),
            )
            .await;
            mount(
                &server,
                "GET",
                "/v1/events",
                200,
                serde_json::json!({
                    "data": [{
                        "id": "evt_synthetic", "type": "invoice.sent", "livemode": false,
                        "data": {"object": {"id": "in_lost_response", "livemode": false}}
                    }],
                    "has_more": false
                }),
            )
            .await;
            wiremock::Mock::given(wiremock::matchers::method("POST"))
                .and(wiremock::matchers::path(
                    "/v1/invoices/in_lost_response/send",
                ))
                .respond_with(wiremock::ResponseTemplate::new(500))
                .expect(0)
                .mount(&server)
                .await;
            let resend = async |id: Uuid| {
                send(
                    State(state.clone()),
                    lawyer_session(lawyer),
                    Extension(kms.clone()),
                    Some(Extension(workflow.clone())),
                    Path((project, id)),
                )
                .await
                .unwrap()
                .status()
            };
            // A sent invoice the ledger cannot record is an error, and the next attempt publishes it.
            store::test_support::refuse_writes(&pg, "matter_invoice").await;
            let unpublished = resend(interrupted).await;
            store::test_support::accept_writes(&pg, "matter_invoice").await;
            assert!(unpublished.is_server_error());
            assert_eq!(resend(interrupted).await, StatusCode::OK);
            // Sending an invoice already sent changes nothing at Stripe.
            assert_eq!(resend(interrupted).await, StatusCode::OK);
            for id in [draft, interrupted] {
                let saved = matter_invoices::find(project, id).await.unwrap().unwrap();
                assert_eq!(saved.status, Status::Sent);
                assert!(saved.client_visible);
            }
            server.verify().await;
            dbos.shutdown().await;
        })
        .await;
    }

    fn lawyer_session(person: Uuid) -> LawyerSession {
        lawyer(Some(person))
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn deleting_a_draft_removes_it_in_stripe_and_releases_it() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            mount(
                &server,
                "GET",
                "/v1/account",
                200,
                serde_json::json!({"id": "acct_sample"}),
            )
            .await;
            let (state, Extension(kms), project, firm, lawyer) = stripe_matter().await;
            let store = &state.application_store;

            let draft = operating_draft(project, firm, lawyer, "in_delete").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_delete",
                200,
                stripe_invoice_body("in_delete", "draft", 2_500),
            )
            .await;
            mount(
                &server,
                "DELETE",
                "/v1/invoices/in_delete",
                200,
                serde_json::json!({"id": "in_delete", "deleted": true}),
            )
            .await;
            let response = delete_draft(
                State(state.clone()),
                lawyer_session(lawyer),
                Extension(kms.clone()),
                Path((project, draft)),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let stored = matter_invoices::find(project, draft)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, Status::Void);
            assert_eq!(
                stored.status_reason.as_deref(),
                Some("Draft deleted before it was sent")
            );
            // Deleting it again returns the voided record.
            assert_eq!(
                delete_stripe_draft(store, kms.as_ref(), project, draft, lawyer)
                    .await
                    .unwrap()
                    .status,
                Status::Void
            );

            // A draft Stripe already deleted closes the same way.
            let vanished = operating_draft(project, firm, lawyer, "in_vanished").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_vanished",
                404,
                serde_json::json!({}),
            )
            .await;
            assert_eq!(
                delete_stripe_draft(store, kms.as_ref(), project, vanished, lawyer)
                    .await
                    .unwrap()
                    .status,
                Status::Void
            );

            // Finalized in Stripe: refused, to be voided instead.
            let finalized = operating_draft(project, firm, lawyer, "in_open").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_open",
                200,
                stripe_invoice_body("in_open", "open", 2_500),
            )
            .await;
            assert!(matches!(
                delete_stripe_draft(store, kms.as_ref(), project, finalized, lawyer)
                    .await
                    .unwrap_err(),
                InvoiceError::Invalid(_)
            ));

            // Sent in Navigator: refused before Stripe is asked.
            let sent = operating_draft(project, firm, lawyer, "in_sent").await;
            matter_invoices::set_status(project, sent, Status::Sent, None)
                .await
                .unwrap();
            let response = delete_draft(
                State(state.clone()),
                lawyer_session(lawyer),
                Extension(kms.clone()),
                Path((project, sent)),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        })
        .await;
    }

    #[test]
    fn only_an_unsent_draft_is_edited_and_every_other_status_names_its_verb() {
        assert!(edit_refusal(Status::Draft).is_none());
        for (status, verb) in [
            (Status::Pending, "invoice create"),
            (Status::Sent, "invoice void"),
            (Status::Disputed, "invoice void"),
            (Status::Paid, "invoice create"),
            (Status::Void, "invoice create"),
            (Status::Uncollectible, "invoice create"),
        ] {
            assert!(edit_refusal(status).unwrap().contains(verb), "{status:?}");
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn editing_a_draft_changes_stripe_then_the_ledger_and_keeps_the_invoice() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            mount(
                &server,
                "GET",
                "/v1/account",
                200,
                serde_json::json!({"id": "acct_sample"}),
            )
            .await;
            let (state, Extension(kms), project, firm, lawyer) = stripe_matter().await;
            let store = &state.application_store;
            let stripe_draft = |id: &str, status: &str, total: i64| {
                serde_json::json!({
                    "id": id, "livemode": false, "auto_advance": false, "status": status,
                    "currency": "usd", "total": total, "subtotal": total, "amount_paid": 0
                })
            };
            let change = |value: serde_json::Value| -> DraftUpdate {
                serde_json::from_value(value).unwrap()
            };
            let today = Utc::now().date_naive();
            let due = today + chrono::Days::new(10);

            // Terms and memo: the invoice keeps its id, amount, and status.
            let draft = operating_draft(project, firm, lawyer, "in_edit").await;
            for (method, path, body) in [
                ("GET", "/v1/invoices/in_edit", stripe_draft("in_edit", "draft", 2_500)),
                (
                    "POST",
                    "/v1/invoices/in_edit",
                    serde_json::json!({"id": "in_edit", "livemode": false}),
                ),
            ] {
                mount(&server, method, path, 200, body).await;
            }
            let response = update(
                State(state.clone()),
                lawyer_session(lawyer),
                Extension(kms.clone()),
                Path((project, draft)),
                Json(change(serde_json::json!({"due_on": due, "memo": " Thank you "}))),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let stored = matter_invoices::find(project, draft)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (stored.id, stored.status, stored.amount_cents, stored.due_on),
                (draft, Status::Draft, 2_500, Some(due))
            );
            assert_eq!(stored.memo.as_deref(), Some("Thank you"));
            // Terms count from today, and an empty memo clears it.
            let cleared = update_stripe_draft(
                store,
                kms.as_ref(),
                project,
                draft,
                &change(serde_json::json!({"terms": "net_30", "memo": ""})),
            )
            .await
            .unwrap();
            assert_eq!(
                (cleared.invoice.due_on, cleared.invoice.memo),
                (Some(today + chrono::Days::new(30)), None)
            );

            // Requests that change nothing, or cannot apply, are refused before Stripe is asked.
            let lines = serde_json::json!([
                {"description": "Consultation", "quantity": 2, "unit_amount_cents": 2_500,
                 "discount": {"amount_cents": 500, "reason": "Courtesy"}}
            ]);
            for refused in [
                serde_json::json!({}),
                serde_json::json!({"discount": {"percent_bps": 1_000, "reason": "Courtesy"}}),
                serde_json::json!({"due_on": today - chrono::Days::new(1)}),
                serde_json::json!({"memo": "m".repeat(1_001)}),
                serde_json::json!({"lines": []}),
                // An Operating approval covers the lines it reviewed.
                serde_json::json!({"lines": lines}),
            ] {
                assert!(matches!(
                    update_stripe_draft(store, kms.as_ref(), project, draft, &change(refused))
                        .await
                        .unwrap_err(),
                    InvoiceError::Invalid(_)
                ));
            }

            // New lines replace the frozen lines and the amount on a draft whose lines are its own.
            let own = operating_draft(project, firm, lawyer, "in_lines").await;
            let pg = billing_api::postgres_db().await.unwrap();
            sqlx::query(
                "UPDATE matter_invoice SET destination=NULL, destination_approval_id=NULL WHERE id=$1",
            )
            .bind(own)
            .execute(pg.pool())
            .await
            .unwrap();
            for (method, path, body) in [
                ("GET", "/v1/invoices/in_lines", stripe_draft("in_lines", "draft", 4_500)),
                (
                    "GET",
                    "/v1/invoices/in_lines/lines",
                    serde_json::json!({"data": [], "has_more": false}),
                ),
                (
                    "POST",
                    "/v1/invoices/in_lines/add_lines",
                    serde_json::json!({"id": "in_lines", "livemode": false}),
                ),
            ] {
                mount(&server, method, path, 200, body).await;
            }
            let edited = update_stripe_draft(
                store,
                kms.as_ref(),
                project,
                own,
                &change(serde_json::json!({"lines": lines})),
            )
            .await
            .unwrap();
            assert_eq!((edited.invoice.id, edited.invoice.amount_cents), (own, 4_500));
            assert_eq!(edited.invoice.status, Status::Draft);
            assert_eq!(edited.line_items.len(), 2);
            assert_eq!(edited.line_items[1].unit_amount_cents, -500);
            let shown = show(
                State(state.clone()),
                lawyer_session(lawyer),
                Path((project, own)),
            )
            .await
            .unwrap();
            assert_eq!(shown.status(), StatusCode::OK);

            // Finalized or deleted in Stripe: refused, and the ledger keeps what it had.
            let finalized = operating_draft(project, firm, lawyer, "in_final").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_final",
                200,
                stripe_draft("in_final", "open", 2_500),
            )
            .await;
            let vanished = operating_draft(project, firm, lawyer, "in_missing").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_missing",
                404,
                serde_json::json!({}),
            )
            .await;
            for id in [finalized, vanished] {
                assert!(matches!(
                    update_stripe_draft(
                        store,
                        kms.as_ref(),
                        project,
                        id,
                        &change(serde_json::json!({"memo": "Later"}))
                    )
                    .await
                    .unwrap_err(),
                    InvoiceError::Invalid(_)
                ));
                let kept = matter_invoices::find(project, id).await.unwrap().unwrap();
                assert!(kept.memo.is_none());
            }

            // Sent in Navigator: refused with the verb that applies; an unknown invoice is not found.
            matter_invoices::set_status(project, finalized, Status::Sent, None)
                .await
                .unwrap();
            for (id, status) in [
                (finalized, StatusCode::UNPROCESSABLE_ENTITY),
                (Uuid::new_v4(), StatusCode::NOT_FOUND),
            ] {
                let response = update(
                    State(state.clone()),
                    lawyer_session(lawyer),
                    Extension(kms.clone()),
                    Path((project, id)),
                    Json(change(serde_json::json!({"memo": "Later"}))),
                )
                .await
                .unwrap();
                assert_eq!(response.status(), status);
            }
            let missing = show(
                State(state.clone()),
                lawyer_session(lawyer),
                Path((project, Uuid::new_v4())),
            )
            .await
            .unwrap();
            assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn closing_a_draft_reads_stripe_before_refusing() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            mount(
                &server,
                "GET",
                "/v1/account",
                200,
                serde_json::json!({"id": "acct_sample"}),
            )
            .await;
            let (state, Extension(kms), project, firm, lawyer) = stripe_matter().await;
            let close_as = |id: Uuid| {
                close(
                    State(state.clone()),
                    lawyer_session(lawyer),
                    Extension(kms.clone()),
                    Path((project, id, "void".into())),
                    Json(CloseInput {
                        reason: "Issued in error".into(),
                    }),
                )
            };

            // Still a draft in Stripe: a draft is deleted, not voided.
            let draft = operating_draft(project, firm, lawyer, "in_still_draft").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_still_draft",
                200,
                stripe_invoice_body("in_still_draft", "draft", 2_500),
            )
            .await;
            assert_eq!(
                close_as(draft).await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
            assert_eq!(
                matter_invoices::find(project, draft)
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                Status::Draft
            );

            // Stripe cannot be read: refused without a change.
            let unreadable = operating_draft(project, firm, lawyer, "in_unreadable").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_unreadable",
                500,
                serde_json::json!({}),
            )
            .await;
            assert_eq!(
                close_as(unreadable).await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );

            // Deleted in Stripe: the refresh already voided it, so the close records the reason.
            let deleted = operating_draft(project, firm, lawyer, "in_deleted_there").await;
            mount(
                &server,
                "GET",
                "/v1/invoices/in_deleted_there",
                404,
                serde_json::json!({}),
            )
            .await;
            assert_eq!(close_as(deleted).await.unwrap().status(), StatusCode::OK);
            assert_eq!(
                matter_invoices::find(project, deleted)
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                Status::Void
            );

            // A sent invoice is voided in Stripe first, then in the ledger.
            let sent = operating_draft(project, firm, lawyer, "in_sent").await;
            matter_invoices::set_status(project, sent, Status::Sent, None)
                .await
                .unwrap();
            mount(
                &server,
                "GET",
                "/v1/invoices/in_sent",
                200,
                stripe_invoice_body("in_sent", "open", 2_500),
            )
            .await;
            mount(
                &server,
                "POST",
                "/v1/invoices/in_sent/void",
                200,
                stripe_invoice_body("in_sent", "void", 2_500),
            )
            .await;
            assert_eq!(close_as(sent).await.unwrap().status(), StatusCode::OK);
            let mut voided = matter_invoices::find(project, sent).await.unwrap().unwrap();
            assert_eq!(voided.status, Status::Void);

            // An invoice frozen before destinations were named keeps its own account.
            voided.destination = None;
            let mut key = None;
            let store = &state.application_store;
            let client = client_for(store, kms.as_ref(), &mut key, project, &voided).await;
            assert!(client.is_ok());
            // A trust route on another account does not claim it; one on its account does, with its own key.
            for (account, opens) in [("acct_trust", true), ("acct_sample", false)] {
                let route = serde_json::json!([{
                    "firm": firm, "state": "NV", "account": account, "dedicated_nevada": true,
                }]);
                let route = route.to_string();
                let _route = crate::test_support::ScopedEnv::set(&[(
                    "NAVIGATOR_STRIPE_TRUST_ROUTES",
                    &route,
                )]);
                let client = client_for(store, kms.as_ref(), &mut key, project, &voided).await;
                assert_eq!(client.is_ok(), opens);
            }
        })
        .await;
    }

    /// A Stripe invoice raised elsewhere joins one matter's ledger once, only
    /// when it is issued, and stays off the client's page.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn importing_from_stripe_admits_one_issued_invoice_for_one_matter() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            mount(
                &server,
                "GET",
                "/v1/account",
                200,
                serde_json::json!({"id": "acct_sample"}),
            )
            .await;
            let (state, kms, project, firm, lawyer_id) = stripe_matter().await;
            for (id, status) in [("in_unissued", "draft"), ("in_issued", "open")] {
                mount(
                    &server,
                    "GET",
                    &format!("/v1/invoices/{id}"),
                    200,
                    stripe_invoice_body(id, status, 4_200),
                )
                .await;
            }
            let import = |project: Uuid, id: &str, operating: bool| {
                import_stripe(
                    State(state.clone()),
                    lawyer_session(lawyer_id),
                    kms.clone(),
                    Path(project),
                    Json(StripeImport {
                        external_id: format!(" {id} "),
                        operating,
                    }),
                )
            };
            // No trust route covers this matter, so trust has no account to read.
            let response = import(project, "in_issued", false).await.unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            let response = import(project, "in_unissued", true).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(
                matter_invoices::for_stripe_account("acct_sample", "in_unissued")
                    .await
                    .unwrap()
                    .is_none()
            );

            let response = import(project, "in_issued", true).await.unwrap();
            assert_eq!(response.status(), StatusCode::CREATED);
            let saved = matter_invoices::for_stripe_account("acct_sample", "in_issued")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.project_id, project);
            assert_eq!(saved.amount_cents, 4_200);
            assert_eq!(saved.status, Status::Sent);
            assert!(!saved.client_visible);

            let other = store::test_support::seed_project_on_firm(
                &state.application_store,
                Some(firm),
                "another matter",
            )
            .await
            .id;
            store::participation::add_participant(
                &state.application_store,
                &store::participation::AddParticipantCommand {
                    project_id: other,
                    person_id: lawyer_id,
                    dri: store::participation::DriRequest::Designate(
                        store::projects::DriSide::Lawyer,
                    ),
                    actor: store::participation::DriActor::System,
                },
            )
            .await
            .unwrap();
            let response = import(other, "in_issued", true).await.unwrap();
            assert_eq!(response.status(), StatusCode::CONFLICT);
        })
        .await;
    }

    async fn stripe_posts(server: &wiremock::MockServer) -> usize {
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .count()
    }

    /// An approval covers one total for one day: a changed balance, an expired
    /// approval, or a different account sends nothing.
    #[tokio::test]
    async fn an_approved_send_stops_when_stripe_no_longer_matches_the_review() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            mount(
                &server,
                "GET",
                "/v1/account",
                200,
                serde_json::json!({"id": "acct_sample"}),
            )
            .await;
            mount(
                &server,
                "GET",
                "/v1/events",
                200,
                serde_json::json!({"data": [], "has_more": false}),
            )
            .await;
            let (state, Extension(kms), project, firm, lawyer) = stripe_matter().await;
            let store = &state.application_store;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let dispatch = |id: Uuid, approved_at| {
                dispatch_to_stripe(store, kms.as_ref(), project, id, Some(approved_at))
            };

            let differs = operating_draft(project, firm, lawyer, "in_changed").await;
            let expired = operating_draft(project, firm, lawyer, "in_expired").await;
            let settled = operating_draft(project, firm, lawyer, "in_zero").await;
            sqlx::query("UPDATE matter_invoice SET amount_cents=0 WHERE id=$1")
                .bind(settled)
                .execute(pg.pool())
                .await
                .unwrap();
            for (id, status, total) in [
                ("in_changed", "draft", 9_999),
                ("in_expired", "open", 2_500),
                ("in_zero", "paid", 0),
            ] {
                mount(
                    &server,
                    "GET",
                    &format!("/v1/invoices/{id}"),
                    200,
                    stripe_invoice_body(id, status, total),
                )
                .await;
            }
            assert!(matches!(
                dispatch(differs, Utc::now()).await,
                Err(InvoiceError::Ledger(MatterInvoiceError::Conflict(message)))
                    if message.contains("differs from the reviewed invoice")
            ));
            assert!(matches!(
                dispatch(expired, Utc::now() - chrono::TimeDelta::hours(24)).await,
                Err(InvoiceError::Ledger(MatterInvoiceError::Conflict(message)))
                    if message.contains("approval expired")
            ));
            assert_eq!(dispatch(settled, Utc::now()).await.unwrap(), Some(false));

            sqlx::query("UPDATE matter_invoice SET stripe_account_id='acct_former' WHERE id=$1")
                .bind(expired)
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(matches!(
                dispatch(expired, Utc::now()).await,
                Err(InvoiceError::DestinationChanged)
            ));
            let trust = matter_invoices::find(project, expired)
                .await
                .unwrap()
                .unwrap();
            let trust = MatterInvoice {
                destination: Some("trust".into()),
                ..trust
            };
            let mut key = None;
            assert!(matches!(
                client_for(store, kms.as_ref(), &mut key, project, &trust).await,
                Err(InvoiceError::DestinationChanged)
            ));
            assert_eq!(stripe_posts(&server).await, 0);
        })
        .await;
    }

    /// A matter that moves to another state leaves its issued invoice payable: the invoice keeps the trust account it
    /// was drafted on. An unsent draft stops, because new money belongs in the matter's current IOLTA.
    #[tokio::test]
    async fn an_invoice_keeps_its_trust_account_after_its_matter_changes_state() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            let (state, Extension(kms), project, firm, lawyer) = stripe_matter().await;
            let store = &state.application_store;
            store_california_key(store, firm, kms.as_ref()).await;
            // The matter names no state, so it now collects into Nevada.
            let routes = serde_json::json!([
                {"firm": firm, "state": "NV", "account": "acct_nevada", "dedicated": true},
                {"firm": firm, "state": "CA", "account": "acct_california", "dedicated": true},
            ])
            .to_string();
            let _routes =
                crate::test_support::ScopedEnv::set(&[("NAVIGATOR_STRIPE_TRUST_ROUTES", &routes)]);
            let mut paid = stripe_invoice_body("in_issued", "paid", 2_500);
            paid["amount_paid"] = 2_500.into();
            for (path, body) in [
                ("/v1/account", serde_json::json!({"id": "acct_california"})),
                ("/v1/invoices/in_issued", paid),
                (
                    "/v1/invoices/in_unsent",
                    stripe_invoice_body("in_unsent", "draft", 2_500),
                ),
                (
                    "/v1/invoice_payments",
                    serde_json::json!({"has_more": false, "data": [{
                        "id": "inpay_ach", "amount_paid": 2_500, "invoice": "in_issued",
                        "payment": {"payment_intent": "pi_ach"}, "livemode": false,
                        "currency": "usd", "status": "paid",
                        "status_transitions": {"paid_at": 1_700_000_000}
                    }]}),
                ),
                (
                    "/v1/charges",
                    serde_json::json!({"data": [], "has_more": false}),
                ),
            ] {
                mount(&server, "GET", path, 200, body).await;
            }

            let issued = california_draft(project, lawyer, "in_issued").await;
            matter_invoices::confirm_stripe_send(project, issued, true)
                .await
                .unwrap();
            let sent = matter_invoices::find(project, issued)
                .await
                .unwrap()
                .unwrap();
            crate::stripe_invoice_webhook::refresh(store, kms.as_ref(), &sent)
                .await
                .unwrap();
            let settled = matter_invoices::find(project, issued)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(settled.status, Status::Paid);
            assert_eq!(
                matter_invoices::payments(issued).await.unwrap()[0].amount_cents,
                2_500
            );

            let unsent = california_draft(project, lawyer, "in_unsent").await;
            assert!(matches!(
                send_invoice(store, kms.as_ref(), project, unsent).await,
                Err(InvoiceError::DestinationChanged)
            ));
            assert_eq!(stripe_posts(&server).await, 0);
        })
        .await;
    }

    async fn store_california_key(
        store: &store::application_store::ApplicationStore,
        firm: Uuid,
        kms: &dyn cloud::RuntimeKms,
    ) {
        let admin = store::firms::memberships_for_firm(store, firm)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.is_dri && row.membership == store::firms::FirmMembership::Admin)
            .unwrap();
        store::firm_secrets::put(
            store,
            store::firm_secrets::SecretPutRequest {
                actor_role: store::persons::Role::Admin,
                actor_person_id: Some(admin.person_id),
                firm_id: firm,
                provider: store::firm_secrets::IntegrationProvider::Stripe,
                kind: store::firm_secrets::IntegrationSecretKind::stripe(
                    model::stripe_keys::Account::California,
                    model::stripe_keys::KeyKind::Secret,
                ),
                value: &["sk_test_", "californiatrust"].concat(),
            },
            kms,
        )
        .await
        .unwrap();
    }

    /// A draft collecting into the California IOLTA, attached to the Stripe invoice `external_id`.
    async fn california_draft(project: Uuid, lawyer: Uuid, external_id: &str) -> Uuid {
        let today = Utc::now().date_naive();
        let pending = matter_invoices::insert_pending(&matter_invoices::DraftPlan {
            project_id: project,
            request_id: Uuid::now_v7(),
            reference: format!("Draft {external_id}"),
            amount_cents: 2_500,
            currency: "USD".into(),
            issued_on: today,
            due_on: today,
            memo: None,
            composition: serde_json::json!({}),
            destination: "trust",
            trust_state: Some("CA".into()),
            stripe_account_id: "acct_california".into(),
            destination_approval_id: None,
            billed_person_id: lawyer,
            created_by: lawyer,
        })
        .await
        .unwrap();
        matter_invoices::attach_stripe(project, pending.id, external_id)
            .await
            .unwrap()
            .id
    }

    /// One request ID names one draft: repeating it with other lines, or after
    /// the Firm's Stripe account changed, refuses instead of rewriting it.
    #[tokio::test]
    async fn a_repeated_draft_request_keeps_its_first_total_and_account() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = stripe_base(&server.uri());
            mount(
                &server,
                "GET",
                "/v1/account",
                200,
                serde_json::json!({"id": "acct_sample"}),
            )
            .await;
            let (state, Extension(kms), project, firm, lawyer) = stripe_matter().await;
            let client = store::persons::create(
                &state.application_store,
                &store::persons::NewPerson::new("Sample Client", "repeat-client@example.test"),
            )
            .await
            .unwrap();
            store::projects::add_participation(
                &state.application_store,
                project,
                client.id,
                "client",
            )
            .await
            .unwrap();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let first = operating_draft(project, firm, lawyer, "in_first").await;
            let request: Uuid =
                sqlx::query_scalar("SELECT request_id FROM matter_invoice WHERE id=$1")
                    .bind(first)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            let again = base_input(serde_json::json!({"request_id": request}));
            assert!(matches!(
                draft(&state, kms.as_ref(), project, lawyer, &again).await,
                Err(InvoiceError::Ledger(MatterInvoiceError::Conflict(message)))
                    if message == "request id"
            ));
            sqlx::query("UPDATE matter_invoice SET stripe_account_id='acct_former' WHERE id=$1")
                .bind(first)
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(matches!(
                draft(&state, kms.as_ref(), project, lawyer, &again).await,
                Err(InvoiceError::DestinationChanged)
            ));
            let kept = matter_invoices::find(project, first)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(kept.amount_cents, 2_500);
            assert!(require_same_total(&kept, 2_500).is_ok());
            assert_eq!(stripe_posts(&server).await, 0);
        })
        .await;
    }
}
