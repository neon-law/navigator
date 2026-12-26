//! Signed Stripe notifications refresh the canonical Matter Invoice ledger.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use store::matter_invoices::{self, MatterInvoice, NewPayment, Source, Status};

use crate::{matter_invoice_api::InvoiceError, AppState};

const MAX_EVENT_BYTES: usize = 2 * 1024 * 1024;

/// The invoice a signed event names: directly, or through the charge a
/// refund or dispute carries (ENG-1441). An event outside the ledger's
/// interest is `Ignored`, never an error — Stripe stops retrying an event
/// answered 204, so an ignored kind is dropped deliberately but never
/// silently.
#[derive(Debug, PartialEq, Eq)]
enum InvoiceRef<'a> {
    Ignored,
    /// The event names a Stripe invoice id.
    Invoice(&'a str),
    /// The event names only payment evidence — a charge and/or its payment
    /// intent — and the ledger resolves the invoice from the payment
    /// recorded for them.
    Charge(Vec<&'a str>),
    /// A bank debit started clearing. The charge names its Customer and no
    /// invoice, so each invoice that Customer can be paying is refreshed.
    Customer(&'a str),
}

impl<'a> InvoiceRef<'a> {
    /// A refund or dispute names no invoice; its charge (and payment
    /// intent) resolve the ledger row whose payment carries them.
    fn payment_evidence(object: &'a Value) -> Result<Self, StatusCode> {
        let charge = optional_field(object, "charge")?;
        let intent = optional_field(object, "payment_intent")?;
        let evidence: Vec<&'a str> = [charge, intent].into_iter().flatten().collect();
        Ok(if evidence.is_empty() {
            Self::Ignored
        } else {
            Self::Charge(evidence)
        })
    }
}

fn optional_field<'a>(object: &'a Value, field: &str) -> Result<Option<&'a str>, StatusCode> {
    match &object[field] {
        Value::Null => Ok(None),
        Value::String(value) => Ok(Some(value.as_str())),
        _ => Err(StatusCode::BAD_REQUEST),
    }
}

fn matching_invoice<'a>(
    event: &'a Value,
    account: &str,
    livemode: bool,
) -> Result<InvoiceRef<'a>, StatusCode> {
    let invalid = StatusCode::BAD_REQUEST;
    if event["livemode"].as_bool() != Some(livemode)
        || (!event["account"].is_null() && event["account"].as_str() != Some(account))
    {
        return Err(invalid);
    }
    let kind = event["type"].as_str().ok_or(invalid)?;
    let object = &event["data"]["object"];
    let id = object["id"].as_str().ok_or(invalid)?;
    Ok(match kind {
        // invoice_payment.paid and a charge refunded in whole or part name
        // their invoice.
        "invoice_payment.paid" | "charge.refunded" => match optional_field(object, "invoice")? {
            Some(invoice) => InvoiceRef::Invoice(invoice),
            None => InvoiceRef::Ignored,
        },
        "invoice.created"
        | "invoice.finalized"
        | "invoice.sent"
        | "invoice.paid"
        | "invoice.payment_failed"
        | "invoice.payment_succeeded"
        | "invoice.voided"
        | "invoice.deleted"
        | "invoice.marked_uncollectible" => InvoiceRef::Invoice(id),
        // A refund created or updated out of band names its invoice when
        // Stripe knows it; otherwise its charge resolves the ledger row.
        "refund.created" | "refund.updated" => match optional_field(object, "invoice")? {
            Some(invoice) => InvoiceRef::Invoice(invoice),
            None => InvoiceRef::payment_evidence(object)?,
        },
        // A chargeback names only its charge; the ledger finds the invoice
        // from the payment recorded for it.
        "charge.dispute.created"
        | "charge.dispute.updated"
        | "charge.dispute.closed"
        | "charge.dispute.funds_withdrawn"
        | "charge.dispute.funds_reinstated" => InvoiceRef::payment_evidence(object)?,
        "charge.pending" => {
            optional_field(object, "customer")?.map_or(InvoiceRef::Ignored, InvoiceRef::Customer)
        }
        _ => InvoiceRef::Ignored,
    })
}

fn valid_signature(secret: &str, header: &str, body: &[u8], now: i64) -> bool {
    let Some(timestamp) = header.split(',').find_map(|part| part.strip_prefix("t=")) else {
        return false;
    };
    if !timestamp
        .parse::<i64>()
        .is_ok_and(|time| now.abs_diff(time) <= 300)
    {
        return false;
    }
    let mut signed = timestamp.as_bytes().to_vec();
    signed.push(b'.');
    signed.extend_from_slice(body);
    header
        .split(',')
        .filter_map(|part| part.strip_prefix("v1="))
        .any(|digest| {
            crate::webhook_auth::verify_hmac_sha256_hex(secret.as_bytes(), &signed, digest)
        })
}

/// The Firm's stored webhook signing secrets, one per Stripe account.
async fn signing_secrets(state: &AppState, firm: uuid::Uuid) -> Vec<String> {
    use model::stripe_keys::{Account, KeyKind};
    use store::firm_secrets::{
        resolve_firm_credential, IntegrationProvider, IntegrationSecretKind,
    };
    let mut secrets = Vec::new();
    for account in Account::ALL {
        let kind = IntegrationSecretKind::stripe(account, KeyKind::Webhook);
        if let Ok(secret) = resolve_firm_credential(
            &state.application_store,
            firm,
            IntegrationProvider::Stripe,
            kind,
            state.runtime_kms.as_ref(),
        )
        .await
        {
            if let Ok(token) = secret.expose_for_provider_call() {
                secrets.push(token.to_owned());
            }
        }
    }
    secrets
}

pub(crate) async fn webhook(
    State(state): State<AppState>,
    Path((firm, account)): Path<(uuid::Uuid, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    if body.len() > MAX_EVENT_BYTES {
        return StatusCode::PAYLOAD_TOO_LARGE;
    }
    let secrets = signing_secrets(&state, firm).await;
    if secrets.is_empty() {
        return StatusCode::NOT_FOUND;
    }
    let header = headers
        .get("stripe-signature")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let now = Utc::now().timestamp();
    if !secrets
        .iter()
        .any(|secret| valid_signature(secret, header, &body, now))
    {
        return StatusCode::UNAUTHORIZED;
    }
    // Authenticate the original bytes and read a single JSON envelope with
    // Serde's default nesting bound. Account, mode, and event fields are
    // checked before selecting an invoice for provider readback.
    let mut parser = serde_json::Deserializer::from_slice(&body);
    let Ok(event) = Value::deserialize(&mut parser) else {
        return StatusCode::BAD_REQUEST;
    };
    if parser.end().is_err() {
        return StatusCode::BAD_REQUEST;
    }
    let Ok(mode) = store::firm_secrets::stripe_mode() else {
        return StatusCode::BAD_REQUEST;
    };
    let mode = mode == store::firm_secrets::Mode::Live;
    let found = match matching_invoice(&event, &account, mode) {
        Ok(InvoiceRef::Invoice(id)) => Ok(vec![(id.to_owned(), None)]),
        Ok(InvoiceRef::Customer(customer)) => {
            store::invoice_debits::payable_by_customer(&account, customer)
                .await
                .map(ledger_targets)
        }
        Ok(InvoiceRef::Charge(evidence)) => {
            let evidence: Vec<String> = evidence.into_iter().map(str::to_owned).collect();
            matter_invoices::for_payment_external(&evidence)
                .await
                .map(ledger_targets)
        }
        Ok(InvoiceRef::Ignored) => {
            tracing::warn!(
                event = "stripe_invoice_event_ignored",
                kind = event["type"].as_str().unwrap_or_default(),
                firm_id = %firm,
                "Stripe event of a kind the invoice ledger does not consume: dropped without retry"
            );
            return StatusCode::NO_CONTENT;
        }
        Err(status) => return status,
    };
    let targets = match found {
        Ok(targets) => targets,
        Err(error) => return refresh_failed(firm, None, &error),
    };
    if targets.is_empty() {
        tracing::warn!(
            event = "stripe_invoice_event_unmatched",
            kind = event["type"].as_str().unwrap_or_default(),
            firm_id = %firm,
            "no ledger invoice matches this charge"
        );
    }
    for (id, ledger_row) in targets {
        if let Err(error) = refresh_matched(&state, firm, &account, &id, ledger_row).await {
            return refresh_failed(firm, Some(&id), error.as_ref());
        }
    }
    StatusCode::NO_CONTENT
}

/// An invoice to refresh: the id to log, and its ledger row when the ledger resolved it.
type Target = (String, Option<(uuid::Uuid, uuid::Uuid)>);

fn ledger_targets(rows: impl IntoIterator<Item = (uuid::Uuid, uuid::Uuid)>) -> Vec<Target> {
    rows.into_iter()
        .map(|row| (row.1.to_string(), Some(row)))
        .collect()
}

/// Log a refresh that did not finish and ask Stripe to deliver the event again.
fn refresh_failed(
    firm: uuid::Uuid,
    stripe_invoice_id: Option<&str>,
    error: &(dyn std::error::Error + 'static),
) -> StatusCode {
    tracing::warn!(
        event = "stripe_invoice_refresh_failed",
        firm_id = %firm,
        stripe_invoice_id,
        error = %error
    );
    StatusCode::SERVICE_UNAVAILABLE
}

/// Resolves the event's invoice and refreshes it from Stripe when the
/// signature's Firm owns it. A dispute or out-of-band refund resolved by
/// ledger evidence has its invoice known even when Stripe's own account
/// lookup cannot find it.
async fn refresh_matched(
    state: &AppState,
    firm: uuid::Uuid,
    account: &str,
    stripe_invoice_id: &str,
    ledger_row: Option<(uuid::Uuid, uuid::Uuid)>,
) -> anyhow::Result<()> {
    let invoice = match ledger_row {
        Some((project_id, invoice_id)) => matter_invoices::find(project_id, invoice_id).await?,
        None => matter_invoices::for_stripe_account(account, stripe_invoice_id).await?,
    };
    let project = match &invoice {
        Some(invoice) => {
            store::projects::find_by_id(&state.application_store, invoice.project_id).await?
        }
        None => None,
    };
    // A Firm's signature refreshes only that Firm's invoices.
    if let Some(invoice) = invoice.filter(|_| project.is_some_and(|p| p.firm_id == Some(firm))) {
        refresh(
            &state.application_store,
            state.runtime_kms.as_ref(),
            &invoice,
        )
        .await?;
    }
    Ok(())
}

/// The reason a draft deleted in Stripe is closed with.
pub(crate) const DELETED_IN_STRIPE: &str = "Draft deleted in Stripe; never sent";

pub(crate) async fn refresh(
    store: &store::application_store::ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    invoice: &MatterInvoice,
) -> anyhow::Result<()> {
    let id = invoice
        .external_id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("invoice has no provider id"))?;
    let mut key = None;
    let stripe =
        crate::matter_invoice_api::client_for(store, kms, &mut key, invoice.project_id, invoice)
            .await?;
    // Read the charges before the invoice: a debit seen here as cleared is then already credited in the snapshot,
    // so the ledger never drops it from "processing" before the payment is recorded. Refunds and disputes come from
    // the same read (ENG-1441).
    let charges = read_back_charges(&stripe, id).await;
    let Some(snapshot) = stripe.invoice_if_exists(id).await? else {
        // Stripe deletes only drafts: a draft deleted there is closed here and its work is billable again.
        if invoice.status == Status::Draft {
            matter_invoices::release_deleted_draft(
                invoice.project_id,
                invoice.id,
                None,
                DELETED_IN_STRIPE,
            )
            .await?;
            return Ok(());
        }
        anyhow::bail!("Stripe no longer has invoice {id}");
    };
    // Look up delivery on the frozen account for both notification and recovery.
    let delivery = match &invoice.stripe_account_id {
        Some(account) if can_publish(invoice, &snapshot) => {
            stripe
                .invoice_was_sent(account, id, invoice.inserted_at.timestamp())
                .await
        }
        _ => Ok(false),
    };
    // The payment is recorded before money that left it.
    apply_snapshot(
        &stripe,
        invoice,
        &snapshot,
        matches!(delivery, Ok(true)),
        holds_invoice(&charges),
    )
    .await?;
    record_debits(invoice, &charges).await?;
    record_returns(&stripe, invoice, &charges).await?;
    delivery?;
    Ok(())
}

/// The invoice's charges. A failed readback degrades to the invoice-only
/// refresh, logged: the recovery queue retries within its window, and
/// refusing the whole refresh would stall payments behind the charge list.
async fn read_back_charges(
    stripe: &billing::stripe::StripeInvoiceClient<'_>,
    id: &str,
) -> Vec<billing::stripe::InvoiceCharge> {
    stripe.invoice_charges(id).await.unwrap_or_else(|error| {
        tracing::warn!(
            event = "stripe_invoice_charges_readback_failed",
            stripe_invoice_id = id,
            error = %error
        );
        Vec::new()
    })
}

fn holds_invoice(charges: &[billing::stripe::InvoiceCharge]) -> bool {
    charges
        .iter()
        .filter_map(|charge| charge.dispute.as_ref())
        .any(billing::stripe::ChargeDispute::holds_invoice)
}

/// Move each bank debit on the invoice to the state its charge reports.
async fn record_debits(
    invoice: &MatterInvoice,
    charges: &[billing::stripe::InvoiceCharge],
) -> anyhow::Result<()> {
    use store::invoice_debits::{observe, DebitState, Observation};
    let reported = charges
        .iter()
        .filter_map(|charge| Some((charge, DebitState::from_charge(&charge.status)?)));
    for (charge, state) in reported {
        let seen = Observation {
            charge_id: &charge.id,
            amount_cents: charge.amount,
            state,
            started_at: DateTime::from_timestamp(charge.created, 0).unwrap_or_default(),
        };
        observe(invoice.id, &seen).await?;
    }
    Ok(())
}

/// Record money that left the invoice's charges, each as its own negative
/// ledger row with the fee at cost: every succeeded refund, and every lost
/// dispute, which is how a returned ACH debit arrives.
async fn record_returns(
    stripe: &billing::stripe::StripeInvoiceClient<'_>,
    invoice: &MatterInvoice,
    charges: &[billing::stripe::InvoiceCharge],
) -> anyhow::Result<()> {
    // Nothing can leave a debit that is still clearing or failed.
    let received = |charge: &&billing::stripe::InvoiceCharge| {
        !matches!(charge.status.as_str(), "pending" | "failed")
    };
    for charge in charges.iter().filter(received) {
        if let Some(dispute) = charge.dispute.as_ref().filter(|dispute| dispute.is_lost()) {
            let fee = dispute.balance_transactions.iter().map(|row| row.fee).sum();
            let reason = dispute.reason.clone();
            record_return(
                invoice,
                &dispute.id,
                dispute.amount,
                dispute.created,
                fee,
                reason,
            )
            .await?;
        }
        // Same degradation discipline as the charge list: a refund
        // readback failure is logged and the next refresh (event or
        // recovery queue) retries it.
        let refunds = match stripe.charge_refunds(&charge.id).await {
            Ok(refunds) => refunds,
            Err(error) => {
                tracing::warn!(
                    event = "stripe_invoice_charges_readback_failed",
                    stripe_invoice_id = invoice.external_id,
                    stripe_charge_id = %charge.id,
                    error = %error
                );
                continue;
            }
        };
        // A pending refund has not moved money yet; its `updated` event or
        // a later readback records it once it has.
        for refund in refunds.iter().filter(|refund| refund.status == "succeeded") {
            let fee = refund.balance_transaction.as_ref().map_or(0, |row| row.fee);
            let reason = refund.reason.clone();
            record_return(
                invoice,
                &refund.id,
                refund.amount,
                refund.created,
                fee,
                reason,
            )
            .await?;
        }
    }
    Ok(())
}

async fn record_return(
    invoice: &MatterInvoice,
    external_id: &str,
    amount_cents: i64,
    created: i64,
    fee_cents: i64,
    memo: Option<String>,
) -> anyhow::Result<()> {
    let received_on = DateTime::from_timestamp(created, 0)
        .ok_or_else(|| billing::BillingError::Provider("invalid Stripe refund date".into()))?
        .date_naive();
    matter_invoices::record_refund(
        invoice.project_id,
        invoice.id,
        None,
        &matter_invoices::NewRefund {
            amount_cents,
            received_on,
            source: Source::Stripe,
            external_id: external_id.to_owned(),
            payer: None,
            memo,
            client_visible: invoice.client_visible,
            fee_cents: fee_cents.max(0),
        },
    )
    .await?;
    Ok(())
}

fn can_publish(invoice: &MatterInvoice, snapshot: &billing::stripe::SentInvoice) -> bool {
    // Imported records retain their sharing setting. Replacements need the
    // same review as a send through Navigator.
    !invoice.client_visible
        && invoice.destination.is_some()
        && invoice.status != Status::Void
        && invoice
            .replacement_state
            .as_ref()
            .is_none_or(|row| row.approved)
        && invoice.amount_cents > 0
        && invoice.amount_cents == snapshot.total
        && matches!(snapshot.status.as_str(), "open" | "paid" | "uncollectible")
}

pub(crate) async fn apply_snapshot(
    stripe: &billing::stripe::StripeInvoiceClient<'_>,
    invoice: &MatterInvoice,
    snapshot: &billing::stripe::SentInvoice,
    confirmed_sent: bool,
    dispute_active: bool,
) -> Result<(), InvoiceError> {
    if snapshot.total != invoice.amount_cents {
        return Err(matter_invoices::MatterInvoiceError::Conflict(
            "Stripe total differs from ledger",
        )
        .into());
    }
    let publish = confirmed_sent && can_publish(invoice, snapshot);
    let status = match snapshot.status.as_str() {
        "draft" => return Ok(()),
        // Finalized in Stripe is sent from the client's side: it is payable at its link and Stripe may have
        // emailed it. The client's portal shows it only once delivery is confirmed (`publish`).
        "open" => Status::Sent,
        "paid" => Status::Paid,
        "void" => Status::Void,
        "uncollectible" => Status::Uncollectible,
        _ => {
            return Err(
                billing::BillingError::Provider("unknown Stripe invoice status".into()).into(),
            )
        }
    };
    if snapshot.amount_paid > 0 && invoice.status != Status::Void {
        for payment in stripe.invoice_payments(&snapshot.id).await? {
            // Out-of-band funds are recorded by the lawyer in the ledger.
            let Some(reference) = payment.payment.payment_intent.or(payment.payment.charge) else {
                continue;
            };
            let received_on = DateTime::from_timestamp(payment.status_transitions.paid_at, 0)
                .ok_or_else(|| {
                    billing::BillingError::Provider("invalid Stripe payment date".into())
                })?
                .date_naive();
            let external_id = if matter_invoices::payments(invoice.id)
                .await?
                .iter()
                .any(|row| {
                    row.source == Source::Stripe
                        && row.external_id.as_deref() == Some(reference.as_str())
                }) {
                reference
            } else {
                payment.id
            };
            if payment.amount_paid > 0 {
                matter_invoices::record_payment(
                    invoice.project_id,
                    invoice.id,
                    None,
                    &NewPayment {
                        amount_cents: payment.amount_paid,
                        received_on,
                        source: Source::Stripe,
                        external_id: Some(external_id),
                        payer: None,
                        memo: None,
                        client_visible: invoice.client_visible || publish,
                    },
                )
                .await?;
            }
        }
    }
    matter_invoices::reconcile_stripe_status(invoice, status, publish, dispute_active).await?;
    Ok(())
}

pub(crate) struct ReconcileSource(pub AppState);

#[async_trait::async_trait]
impl workflows::dbos_engine::invoice_reconciliation::Source for ReconcileSource {
    async fn invoices(
        &self,
    ) -> Result<
        Vec<(uuid::Uuid, uuid::Uuid)>,
        workflows::dbos_engine::invoice_reconciliation::ReconcileError,
    > {
        matter_invoices::stripe_refresh_queue()
            .await
            .map_err(|_| workflows::dbos_engine::invoice_reconciliation::ReconcileError)
    }

    async fn refresh(&self, project: uuid::Uuid, id: uuid::Uuid) -> bool {
        let Ok(Some(invoice)) = matter_invoices::find(project, id).await else {
            return false;
        };
        refresh(
            &self.0.application_store,
            self.0.runtime_kms.as_ref(),
            &invoice,
        )
        .await
        .is_ok()
    }
}

#[async_trait::async_trait]
impl workflows::dbos_engine::invoice_debit::Source for ReconcileSource {
    async fn clearing(
        &self,
    ) -> Result<
        Vec<store::invoice_debits::ClearingDebit>,
        workflows::dbos_engine::invoice_debit::DebitError,
    > {
        store::invoice_debits::clearing()
            .await
            .map_err(|_| workflows::dbos_engine::invoice_debit::DebitError)
    }

    async fn advance(
        &self,
        debit: &store::invoice_debits::ClearingDebit,
    ) -> Option<store::invoice_debits::DebitState> {
        use workflows::dbos_engine::invoice_reconciliation::Source as _;
        if !self.refresh(debit.project_id, debit.invoice_id).await {
            return None;
        }
        store::invoice_debits::state(&debit.charge_id).await.ok()?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;

    #[test]
    fn stripe_signature_covers_the_exact_payload_and_expires() {
        let secret = hex::encode(rand::random::<[u8; 32]>());
        let wrong_secret = hex::encode(rand::random::<[u8; 32]>());
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(b"1000.{}");
        let signature = format!(
            "t=1000,v1=00,v1={}",
            hex::encode(mac.finalize().into_bytes())
        );
        assert!(valid_signature(&secret, &signature, b"{}", 1100));
        assert!(!valid_signature(&secret, &signature, b"{ }", 1100));
        assert!(!valid_signature(&secret, &signature, b"{}", 1301));
        assert!(!valid_signature(&wrong_secret, &signature, b"{}", 1100));
    }

    #[test]
    fn notification_requires_matching_account_mode_and_invoice_fields() {
        let mut event = serde_json::json!({
            "type": "invoice.sent", "account": "acct_sample", "livemode": false,
            "data": { "object": { "id": "in_sample" } }
        });
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Invoice("in_sample"))
        );
        assert_eq!(
            matching_invoice(&event, "acct_other", false),
            Err(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            matching_invoice(&event, "acct_sample", true),
            Err(StatusCode::BAD_REQUEST)
        );

        event["type"] = Value::from("invoice_payment.paid");
        event["data"]["object"] = serde_json::json!({"id": "inpay_sample", "invoice": "in_sample"});
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Invoice("in_sample"))
        );
        event["data"]["object"]["invoice"] = Value::from(true);
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Err(StatusCode::BAD_REQUEST)
        );
    }

    #[test]
    fn a_signature_without_a_timestamp_or_outside_five_minutes_is_rejected() {
        let owned = test_webhook_secret();
        let secret = owned.as_str();
        assert!(!valid_signature(secret, "v1=00", b"{}", 1_000));
        assert!(!valid_signature(secret, "t=nope,v1=00", b"{}", 1_000));
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(b"700.{}");
        let header = format!("t=700,v1={}", hex::encode(mac.finalize().into_bytes()));
        assert!(valid_signature(secret, &header, b"{}", 1_000));
        assert!(!valid_signature(secret, &header, b"{}", 1_001));
    }

    #[test]
    fn each_invoice_notification_names_an_invoice_or_is_ignored() {
        let mut event = serde_json::json!({
            "type": "invoice.sent",
            "account": null,
            "livemode": false,
            "data": { "object": { "id": "in_sample" } }
        });
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Invoice("in_sample"))
        );
        for kind in [
            "invoice.created",
            "invoice.finalized",
            "invoice.paid",
            "invoice.voided",
            "invoice.deleted",
            "invoice.marked_uncollectible",
            "invoice.payment_failed",
            "invoice.payment_succeeded",
        ] {
            event["type"] = Value::from(kind);
            assert_eq!(
                matching_invoice(&event, "acct_sample", false),
                Ok(InvoiceRef::Invoice("in_sample")),
                "{kind}"
            );
        }
        event["type"] = Value::Null;
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Err(StatusCode::BAD_REQUEST)
        );
        event["type"] = Value::from("invoice.created");
        event["data"]["object"] = serde_json::json!({});
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Err(StatusCode::BAD_REQUEST)
        );
        event["type"] = Value::from("invoice_payment.paid");
        event["data"]["object"] = serde_json::json!({"id": "inpay_sample", "invoice": null});
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Ignored)
        );
        event["type"] = Value::from("charge.pending");
        event["data"]["object"] = serde_json::json!({"id": "py_sample", "customer": "cus_sample"});
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Customer("cus_sample"))
        );
        event["type"] = Value::from("customer.created");
        event["data"]["object"] = serde_json::json!({"id": "cus_sample"});
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Ignored)
        );
    }

    #[test]
    fn refund_and_dispute_events_resolve_their_invoice_or_charge() {
        let mut event = serde_json::json!({
            "type": "charge.refunded",
            "account": null,
            "livemode": false,
            "data": { "object": {
                "id": "ch_sample", "invoice": "in_sample"
            }}
        });
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Invoice("in_sample"))
        );

        // A refund event names its invoice when Stripe knows it; otherwise
        // its charge (and payment intent) resolve the ledger row.
        event["type"] = Value::from("refund.created");
        event["data"]["object"] = serde_json::json!({
            "id": "re_sample", "invoice": "in_sample", "charge": "ch_sample"
        });
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Invoice("in_sample"))
        );
        event["data"]["object"] = serde_json::json!({
            "id": "re_sample", "invoice": null, "charge": "ch_sample",
            "payment_intent": "pi_sample"
        });
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Charge(vec!["ch_sample", "pi_sample"]))
        );
        event["data"]["object"] = serde_json::json!({"id": "re_sample"});
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Ignored)
        );

        // A chargeback names only its charge.
        event["type"] = Value::from("charge.dispute.created");
        event["data"]["object"] = serde_json::json!({
            "id": "dp_sample", "charge": "ch_sample", "payment_intent": null
        });
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Ok(InvoiceRef::Charge(vec!["ch_sample"]))
        );
        for kind in [
            "charge.dispute.updated",
            "charge.dispute.closed",
            "charge.dispute.funds_withdrawn",
            "charge.dispute.funds_reinstated",
        ] {
            event["type"] = Value::from(kind);
            assert_eq!(
                matching_invoice(&event, "acct_sample", false),
                Ok(InvoiceRef::Charge(vec!["ch_sample"])),
                "{kind}"
            );
        }
    }

    fn test_webhook_secret() -> String {
        format!("whsec_{}", uuid::Uuid::now_v7().simple())
    }

    fn sign(secret: &str, body: &[u8], timestamp: i64) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(format!("{timestamp}.").as_bytes());
        mac.update(body);
        format!(
            "t={timestamp},v1={}",
            hex::encode(mac.finalize().into_bytes())
        )
    }

    fn livemode() -> bool {
        store::firm_secrets::stripe_mode().expect("stripe mode reads")
            == store::firm_secrets::Mode::Live
    }

    async fn post(
        state: &crate::AppState,
        firm: uuid::Uuid,
        account: &str,
        body: &[u8],
        signature: Option<&str>,
    ) -> StatusCode {
        let mut headers = HeaderMap::new();
        if let Some(signature) = signature {
            headers.insert(
                "stripe-signature",
                signature.parse().expect("signature header"),
            );
        }
        webhook(
            State(state.clone()),
            Path((firm, account.to_string())),
            headers,
            Bytes::copy_from_slice(body),
        )
        .await
    }

    async fn state_with_webhook_secret(
        db: store::application_store::ApplicationStore,
        firm: uuid::Uuid,
        secret: &str,
    ) -> crate::AppState {
        let dri = store::firms::memberships_for_firm(&db, firm)
            .await
            .expect("firm memberships")
            .into_iter()
            .find(|row| row.is_dri && row.membership == store::firms::FirmMembership::Admin)
            .expect("fixture firm has an admin DRI");
        let kms = cloud::FakeKms::new("stripe-webhook-coverage");
        store::firm_secrets::put(
            &db,
            store::firm_secrets::SecretPutRequest {
                actor_role: store::persons::Role::Admin,
                actor_person_id: Some(dri.person_id),
                firm_id: firm,
                provider: store::firm_secrets::IntegrationProvider::Stripe,
                kind: store::firm_secrets::IntegrationSecretKind::stripe(
                    model::stripe_keys::Account::Operating,
                    model::stripe_keys::KeyKind::Webhook,
                ),
                value: secret,
            },
            &kms,
        )
        .await
        .expect("store the webhook secret");
        let mut state = crate::test_support::app_state(db).await;
        state.runtime_kms = std::sync::Arc::new(kms);
        state
    }

    async fn seeded_firm(
        db: &store::application_store::ApplicationStore,
        name: &str,
    ) -> (store::projects::Project, uuid::Uuid) {
        store::test_support::seed_compiled_brands_postgres(db).await;
        let firm = store::firms::firm_id_for_brand_key(db, store::firms::CLOSED_BRAND_KEYS[0])
            .await
            .expect("brand firm lookup")
            .expect("fixture brand belongs to a firm");
        let project = store::test_support::seed_project_on_firm(db, Some(firm), name).await;
        (project, firm)
    }

    #[tokio::test]
    async fn the_webhook_refuses_an_oversized_unsigned_or_unreadable_body() {
        let account = "acct_sample";
        let firm = uuid::Uuid::now_v7();
        let bare = crate::test_support::app_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        let huge = vec![b'{'; MAX_EVENT_BYTES + 1];
        assert_eq!(
            post(&bare, firm, account, &huge, None).await,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            post(&bare, firm, account, b"{}", None).await,
            StatusCode::NOT_FOUND
        );
        signed_webhook_bodies_are_refused(account).await;
    }

    #[allow(clippy::too_many_lines)]
    async fn signed_webhook_bodies_are_refused(account: &str) {
        let account = account.to_string();
        store::test_support::with_postgres(async move {
            let owned = test_webhook_secret();
            let secret = owned.as_str();
            let db = store::application_store::ApplicationStore::uninitialized();
            let (_project, firm) = seeded_firm(&db, "stripe webhook refusal").await;
            let state = state_with_webhook_secret(db, firm, secret).await;
            let body = b"{}";
            assert_eq!(
                post(&state, firm, &account, body, Some("t=1,v1=00")).await,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                post(&state, firm, &account, body, None).await,
                StatusCode::UNAUTHORIZED
            );

            let now = Utc::now().timestamp();
            assert_eq!(
                post(&state, firm, &account, b"{", Some(&sign(secret, b"{", now))).await,
                StatusCode::BAD_REQUEST
            );
            let trailing = b"{}{}";
            assert_eq!(
                post(
                    &state,
                    firm,
                    &account,
                    trailing,
                    Some(&sign(secret, trailing, now))
                )
                .await,
                StatusCode::BAD_REQUEST
            );

            let logs = crate::test_tracing::capture_text();
            let live = livemode();
            let ignored = serde_json::to_vec(&serde_json::json!({
                "type": "customer.created",
                "account": account,
                "livemode": live,
                "data": { "object": { "id": "cus_sample" } }
            }))
            .unwrap();
            assert_eq!(
                post(
                    &state,
                    firm,
                    &account,
                    &ignored,
                    Some(&sign(secret, &ignored, now))
                )
                .await,
                StatusCode::NO_CONTENT
            );
            // A chargeback no ledger payment records is dropped without retry.
            let dispute = serde_json::to_vec(&serde_json::json!({
                "type": "charge.dispute.created",
                "account": account,
                "livemode": live,
                "data": { "object": { "id": "dp_sample", "charge": "ch_unrecorded_sample" } }
            }))
            .unwrap();
            assert_eq!(
                post(
                    &state,
                    firm,
                    &account,
                    &dispute,
                    Some(&sign(secret, &dispute, now))
                )
                .await,
                StatusCode::NO_CONTENT
            );
            let logged = logs.text();
            for named in ["customer.created", "charge.dispute.created"] {
                assert!(logged.contains(named), "{logged}");
            }
            // A deployment whose Stripe mode is unreadable takes no event.
            let staging = crate::test_support::ScopedEnv::set(&[("NAVIGATOR_STAGING", "perhaps")]);
            let signature = sign(secret, &dispute, now);
            let unread = post(&state, firm, &account, &dispute, Some(&signature)).await;
            drop(staging);
            assert_eq!(unread, StatusCode::BAD_REQUEST);
            // A chargeback the ledger cannot look up is left for Stripe to retry.
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            store::test_support::hide_table(&pg, "matter_invoice_payment").await;
            let signature = sign(secret, &dispute, now);
            let lost = post(&state, firm, &account, &dispute, Some(&signature)).await;
            store::test_support::restore_table(&pg, "matter_invoice_payment").await;
            assert_eq!(lost, StatusCode::SERVICE_UNAVAILABLE);
            let mismatch = serde_json::to_vec(&serde_json::json!({
                "type": "invoice.created",
                "account": "acct_other",
                "livemode": live,
                "data": { "object": { "id": "in_sample" } }
            }))
            .unwrap();
            assert_eq!(
                post(
                    &state,
                    firm,
                    &account,
                    &mismatch,
                    Some(&sign(secret, &mismatch, now))
                )
                .await,
                StatusCode::BAD_REQUEST
            );
            let missing_type = serde_json::to_vec(&serde_json::json!({
                "account": account,
                "livemode": live,
                "data": { "object": { "id": "in_sample" } }
            }))
            .unwrap();
            assert_eq!(
                post(
                    &state,
                    firm,
                    &account,
                    &missing_type,
                    Some(&sign(secret, &missing_type, now))
                )
                .await,
                StatusCode::BAD_REQUEST
            );
        })
        .await;
    }

    async fn ledger_invoice(
        project: uuid::Uuid,
        external_id: &str,
        status: Status,
    ) -> MatterInvoice {
        matter_invoices::record(
            project,
            None,
            &matter_invoices::NewRecord {
                source: Source::Stripe,
                external_id: external_id.to_string(),
                amount_cents: 2_500,
                currency: "USD".into(),
                status,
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
        .expect("record invoice")
    }

    fn snapshot(
        id: &str,
        status: &str,
        total: i64,
        amount_paid: i64,
    ) -> billing::stripe::SentInvoice {
        billing::stripe::SentInvoice {
            id: id.to_string(),
            livemode: false,
            status: status.to_string(),
            currency: "usd".to_string(),
            total,
            amount_paid,
            hosted_invoice_url: None,
            number: None,
            invoice_pdf: None,
        }
    }

    static STRIPE_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn a_snapshot_updates_the_ledger_or_refuses_a_different_total() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let project = store::test_support::seed_project(&db, "stripe snapshot").await;
            let stripe = billing::stripe::StripeInvoiceClient::new("sk_test_synthetic", false)
                .expect("sandbox client");
            let project_id = project.id;
            let mismatch = ledger_invoice(project_id, "in_mismatch", Status::Draft).await;
            let err = apply_snapshot(
                &stripe,
                &mismatch,
                &snapshot("in_mismatch", "open", 1, 0),
                false,
                false,
            )
            .await
            .unwrap_err();
            assert!(matches!(
                err,
                InvoiceError::Ledger(matter_invoices::MatterInvoiceError::Conflict(_))
            ));
            let unknown = ledger_invoice(project_id, "in_unknown", Status::Draft).await;
            let err = apply_snapshot(
                &stripe,
                &unknown,
                &snapshot("in_unknown", "weird", 2_500, 0),
                false,
                false,
            )
            .await
            .unwrap_err();
            assert!(matches!(err, InvoiceError::Billing(_)));

            for (external_id, provider, confirmed, paid, expect) in [
                ("in_draft", "draft", false, 0, Status::Draft),
                // Open in Stripe is sent, whatever the delivery evidence; publishing waits on confirmed delivery.
                ("in_openhold", "open", false, 0, Status::Sent),
                ("in_opensent", "open", true, 0, Status::Sent),
                ("in_void", "void", false, 0, Status::Void),
                (
                    "in_uncollect",
                    "uncollectible",
                    false,
                    0,
                    Status::Uncollectible,
                ),
                ("in_paidzero", "paid", false, 0, Status::Paid),
            ] {
                let invoice = ledger_invoice(project_id, external_id, Status::Draft).await;
                apply_snapshot(
                    &stripe,
                    &invoice,
                    &snapshot(external_id, provider, 2_500, paid),
                    confirmed,
                    false,
                )
                .await
                .expect(external_id);
                let stored = matter_invoices::find(project.id, invoice.id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(stored.status, expect, "{external_id}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn confirmed_delivery_publishes_the_original_draft_and_preserves_private_records() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (project, _) = seeded_firm(&db, "confirmed invoice delivery").await;
            let person = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Synthetic Payer", "synthetic-payer@example.com"),
            )
            .await
            .unwrap();
            let today = Utc::now().date_naive();
            let plan = matter_invoices::DraftPlan {
                project_id: project.id,
                request_id: uuid::Uuid::now_v7(),
                reference: "Synthetic invoice".into(),
                amount_cents: 2_500,
                currency: "USD".into(),
                issued_on: today,
                due_on: today,
                memo: None,
                composition: serde_json::json!({}),
                destination: "trust",
                trust_state: Some("NV".into()),
                stripe_account_id: "acct_synthetic".into(),
                destination_approval_id: None,
                billed_person_id: person.id,
                created_by: person.id,
            };
            let pending = matter_invoices::insert_pending(&plan).await.unwrap();
            let draft = matter_invoices::attach_stripe(project.id, pending.id, "in_confirmed")
                .await
                .unwrap();
            let stripe =
                billing::stripe::StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
            let open = snapshot("in_confirmed", "open", 2_500, 0);
            apply_snapshot(&stripe, &draft, &open, false, false)
                .await
                .unwrap();
            let stored = matter_invoices::find(project.id, draft.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, Status::Sent);
            assert!(!stored.visible_to_client());

            // Apply a newer payment snapshot first, then replay older send evidence.
            let paid = snapshot("in_confirmed", "paid", 2_500, 0);
            apply_snapshot(&stripe, &draft, &paid, false, false)
                .await
                .unwrap();
            for _ in 0..2 {
                apply_snapshot(&stripe, &draft, &open, true, false)
                    .await
                    .unwrap();
            }
            let stored = matter_invoices::for_stripe_account("acct_synthetic", "in_confirmed")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.id, draft.id);
            assert_eq!(stored.status, Status::Paid);
            assert!(stored.visible_to_client());

            let private = ledger_invoice(project.id, "in_private", Status::Sent).await;
            let open = snapshot("in_private", "open", 2_500, 0);
            apply_snapshot(&stripe, &private, &open, true, false)
                .await
                .unwrap();
            let stored = matter_invoices::find(project.id, private.id)
                .await
                .unwrap()
                .unwrap();
            assert!(!stored.visible_to_client());
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_paid_snapshot_records_stripe_payments_and_skips_blank_ones() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = crate::test_support::ScopedEnv::set(&[(
                "NAVIGATOR_STRIPE_API_BASE",
                &server.uri(),
            )]);
            let stripe = billing::stripe::StripeInvoiceClient::new("sk_test_synthetic", false)
                .expect("sandbox client");
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let project = store::test_support::seed_project(&db, "stripe payments").await;
            let invoice = matter_invoices::record(
                project.id,
                None,
                &matter_invoices::NewRecord {
                    source: Source::Stripe,
                    external_id: "in_paid".into(),
                    amount_cents: 2_500,
                    currency: "USD".into(),
                    status: Status::Sent,
                    reference: None,
                    issued_on: None,
                    due_on: None,
                    payer: None,
                    memo: None,
                    client_visible: true,
                    receipt_document_id: None,
                },
            )
            .await
            .unwrap();
            let payment = |id: &str,
                           amount: i64,
                           intent: Option<&str>,
                           charge: Option<&str>,
                           paid_at: i64| {
                serde_json::json!({
                    "id": id,
                    "amount_paid": amount,
                    "status_transitions": { "paid_at": paid_at },
                    "payment": { "payment_intent": intent, "charge": charge },
                    "invoice": "in_paid",
                    "livemode": false,
                    "currency": "usd",
                    "status": "paid"
                })
            };
            wiremock::Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path("/v1/invoice_payments"))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({
                        "data": [
                            payment("inpay_blank", 100, None, None, 1_700_000_000),
                            payment("inpay_zero", 0, Some("pi_zero"), None, 1_700_000_000),
                            payment("inpay_ok", 1_000, Some("pi_ok"), None, 1_700_000_000),
                            payment("inpay_charge", 500, None, Some("ch_ok"), 1_700_000_000)
                        ],
                        "has_more": false
                    }),
                ))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            apply_snapshot(
                &stripe,
                &invoice,
                &snapshot("in_paid", "paid", 2_500, 1_500),
                true,
                false,
            )
            .await
            .unwrap();
            let payments = matter_invoices::payments(invoice.id).await.unwrap();
            let ids: Vec<_> = payments
                .iter()
                .filter_map(|row| row.external_id.clone())
                .collect();
            assert_eq!(ids, ["inpay_ok", "inpay_charge"]);
            assert_eq!(
                matter_invoices::find(project.id, invoice.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                Status::Paid
            );

            matter_invoices::record_payment(
                project.id,
                invoice.id,
                None,
                &matter_invoices::NewPayment {
                    amount_cents: 200,
                    received_on: chrono::NaiveDate::from_ymd_opt(2023, 11, 14).unwrap(),
                    source: Source::Stripe,
                    external_id: Some("pi_again".into()),
                    payer: None,
                    memo: None,
                    client_visible: true,
                },
            )
            .await
            .unwrap();
            wiremock::Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path("/v1/invoice_payments"))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "data": [payment("inpay_again", 200, Some("pi_again"), None, 1_700_000_000)],
                    "has_more": false
                })))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            let stored = matter_invoices::find(project.id, invoice.id)
                .await
                .unwrap()
                .unwrap();
            apply_snapshot(
                &stripe,
                &stored,
                &snapshot("in_paid", "paid", 2_500, 200),
                false,
                false,
            )
            .await
            .unwrap();
            assert_eq!(
                matter_invoices::payments(invoice.id)
                    .await
                    .unwrap()
                    .iter()
                    .filter(|row| row.external_id.as_deref() == Some("pi_again"))
                    .count(),
                1
            );

            wiremock::Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path("/v1/invoice_payments"))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({
                        "data": [payment("inpay_bad", 100, Some("pi_bad"), None, i64::MAX)],
                        "has_more": false
                    }),
                ))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            let err = apply_snapshot(
                &stripe,
                &stored,
                &snapshot("in_paid", "paid", 2_500, 100),
                false,
                false,
            )
            .await
            .unwrap_err();
            assert!(matches!(err, InvoiceError::Billing(_)), "{err}");
        })
        .await;
    }

    /// An invoice no provider holds has nothing to refresh, and a refund whose
    /// date Stripe garbles is an error rather than a dated row.
    #[tokio::test]
    async fn an_unlinked_invoice_or_undated_refund_records_nothing() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (project, _) = seeded_firm(&db, "Undated refund").await;
            let mut invoice = ledger_invoice(project.id, "in_undated", Status::Sent).await;
            let undated = record_return(&invoice, "re_sample", 100, i64::MAX, 0, None).await;
            assert!(undated.unwrap_err().to_string().contains("refund date"));
            invoice.external_id = None;
            let unlinked = refresh(&db, &cloud::NoRuntimeKms, &invoice).await;
            assert!(unlinked.unwrap_err().to_string().contains("no provider id"));
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::items_after_statements)]
    async fn a_stored_invoice_refreshes_or_the_queue_skips_a_missing_one() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (project, firm) = seeded_firm(&db, "stripe webhook").await;
            let person = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Webhook Lawyer", "webhook-lawyer@example.com"),
            )
            .await
            .unwrap();
            let invoice = matter_invoices::record_verified_stripe(
                project.id,
                person.id,
                &matter_invoices::NewRecord {
                    source: Source::Stripe,
                    external_id: "in_queue".into(),
                    amount_cents: 2_500,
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
                "acct_sample",
            )
            .await
            .unwrap();
            let owned = test_webhook_secret();
            let secret = owned.as_str();
            let state = state_with_webhook_secret(db, firm, secret).await;
            let now = Utc::now().timestamp();
            let live = livemode();
            let body = serde_json::to_vec(&serde_json::json!({
                "type": "invoice.paid",
                "account": "acct_sample",
                "livemode": live,
                "data": { "object": { "id": "in_queue" } }
            }))
            .unwrap();
            let mut headers = HeaderMap::new();
            headers.insert(
                "stripe-signature",
                sign(secret, &body, now).parse().unwrap(),
            );
            assert_eq!(
                webhook(
                    State(state.clone()),
                    Path((firm, "acct_sample".to_string())),
                    headers,
                    Bytes::from(body)
                )
                .await,
                StatusCode::SERVICE_UNAVAILABLE
            );
            let absent = serde_json::to_vec(&serde_json::json!({
                "type": "invoice.created",
                "account": null,
                "livemode": live,
                "data": { "object": { "id": "in_absent" } }
            }))
            .unwrap();
            let mut headers = HeaderMap::new();
            headers.insert(
                "stripe-signature",
                sign(secret, &absent, now).parse().unwrap(),
            );
            assert_eq!(
                webhook(
                    State(state.clone()),
                    Path((firm, "acct_sample".to_string())),
                    headers,
                    Bytes::from(absent)
                )
                .await,
                StatusCode::NO_CONTENT
            );

            use workflows::dbos_engine::invoice_reconciliation::Source as InvoiceSource;
            let source = ReconcileSource(state);
            let queued = InvoiceSource::invoices(&source).await.unwrap();
            assert!(queued.contains(&(project.id, invoice.id)));
            assert!(!InvoiceSource::refresh(&source, project.id, uuid::Uuid::now_v7()).await);
            assert!(!InvoiceSource::refresh(&source, project.id, invoice.id).await);
        })
        .await;
    }

    /// The Firm's Operating key, so a refresh reaches the loopback Stripe stand-in.
    async fn store_operating_key(
        db: &store::application_store::ApplicationStore,
        firm: uuid::Uuid,
        kms: &dyn cloud::RuntimeKms,
    ) {
        let dri = store::firms::memberships_for_firm(db, firm)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.is_dri && row.membership == store::firms::FirmMembership::Admin)
            .unwrap();
        store::firm_secrets::put(
            db,
            store::firm_secrets::SecretPutRequest {
                actor_role: store::persons::Role::Admin,
                actor_person_id: Some(dri.person_id),
                firm_id: firm,
                provider: store::firm_secrets::IntegrationProvider::Stripe,
                kind: store::firm_secrets::IntegrationSecretKind::stripe(
                    model::stripe_keys::Account::Operating,
                    model::stripe_keys::KeyKind::Secret,
                ),
                value: "sk_test_synthetic",
            },
            kms,
        )
        .await
        .unwrap();
    }

    /// A $25.00 draft on the Operating account, billed to `person`.
    async fn operating_draft(
        project: uuid::Uuid,
        firm: uuid::Uuid,
        person: uuid::Uuid,
        external_id: &str,
    ) -> MatterInvoice {
        let today = Utc::now().date_naive();
        let plan = matter_invoices::DraftPlan {
            project_id: project,
            request_id: uuid::Uuid::now_v7(),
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
            billed_person_id: person,
            created_by: person,
        };
        let pending = matter_invoices::insert_pending_operating(
            &plan,
            firm,
            store::invoice_destinations::EARNED_WORK,
            "digest",
        )
        .await
        .unwrap();
        matter_invoices::attach_stripe(project, pending.id, external_id)
            .await
            .unwrap()
    }

    /// Stripe's whole answer about `in_debit` while its one charge has this status.
    async fn stripe_shows(server: &wiremock::MockServer, charge: &str, status: &str) {
        let paid = status == "succeeded";
        let page = |row| serde_json::json!({"data": [row], "has_more": false});
        server.reset().await;
        for (path, body) in [
            ("/v1/account", serde_json::json!({"id": "acct_sample"})),
            (
                "/v1/invoices/in_debit",
                serde_json::json!({
                    "id": "in_debit", "livemode": false, "currency": "usd", "total": 2_500,
                    "status": if paid { "paid" } else { "open" },
                    "amount_paid": if paid { 2_500 } else { 0 }
                }),
            ),
            (
                "/v1/invoice_payments",
                page(serde_json::json!({
                    "id": "inpay_debit", "invoice": "in_debit", "livemode": false,
                    "currency": "usd", "payment": {"payment_intent": "pi_debit"},
                    "status": if paid { "paid" } else { "open" },
                    "amount_paid": paid.then_some(2_500),
                    "status_transitions": {"paid_at": paid.then_some(1_700_400_000)}
                })),
            ),
            (
                "/v1/charges",
                page(serde_json::json!({
                    "id": charge, "payment_intent": "pi_debit", "livemode": false,
                    "amount": 2_500, "created": 1_700_000_000, "status": status
                })),
            ),
            (
                "/v1/refunds",
                serde_json::json!({"data": [], "has_more": false}),
            ),
            (
                "/v1/events",
                serde_json::json!({"data": [], "has_more": false}),
            ),
        ] {
            wiremock::Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path(path))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
                .mount(server)
                .await;
        }
    }

    #[tokio::test]
    async fn a_bank_debit_is_processing_until_dbos_sees_it_fail_or_clear() {
        use store::invoice_debits::{clearing, DebitState};
        use workflows::dbos_engine::invoice_debit::Source as DebitSource;
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = crate::test_support::ScopedEnv::set(&[
                ("NAVIGATOR_ENVIRONMENT", "dev"),
                ("NAVIGATOR_STRIPE_API_BASE", &server.uri()),
            ]);
            let db = store::application_store::ApplicationStore::uninitialized();
            let (project, firm) = seeded_firm(&db, "stripe clearing debit").await;
            let owned = test_webhook_secret();
            let state = state_with_webhook_secret(db.clone(), firm, &owned).await;
            store_operating_key(&db, firm, state.runtime_kms.as_ref()).await;
            let payer = store::persons::NewPerson::new("Debit Payer", "debit-payer@example.com");
            let payer = store::persons::create(&db, &payer).await.unwrap().id;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            store::stripe_customers::lock_identity(&pg, firm, "acct_sample", payer)
                .await
                .unwrap()
                .save("cus_Payer")
                .await
                .unwrap();
            let invoice = operating_draft(project.id, firm, payer, "in_debit").await;
            matter_invoices::set_status(project.id, invoice.id, Status::Sent, None)
                .await
                .unwrap();

            let pending = serde_json::to_vec(&serde_json::json!({
                "type": "charge.pending", "account": null, "livemode": livemode(),
                "data": {"object": {"id": "py_one", "customer": "cus_Payer"}}
            }))
            .unwrap();
            let notify = || async {
                let signature = sign(&owned, &pending, Utc::now().timestamp());
                post(&state, firm, "acct_sample", &pending, Some(&signature)).await
            };
            let ledger = || async {
                let row = matter_invoices::find(project.id, invoice.id)
                    .await
                    .unwrap()
                    .unwrap();
                (row.status, row.processing_cents(), row.amount_paid_cents)
            };
            let source = ReconcileSource(state.clone());

            // Stripe redelivers the event when the invoice could not be read.
            assert_eq!(notify().await, StatusCode::SERVICE_UNAVAILABLE);

            stripe_shows(&server, "py_one", "pending").await;
            assert_eq!(notify().await, StatusCode::NO_CONTENT);
            assert_eq!(ledger().await, (Status::Sent, 2_500, 0));
            let first = DebitSource::clearing(&source).await.unwrap().remove(0);
            assert_eq!(first.charge_id, "py_one");
            assert_eq!(source.advance(&first).await, Some(DebitState::Clearing));

            stripe_shows(&server, "py_one", "failed").await;
            assert_eq!(source.advance(&first).await, Some(DebitState::Failed));
            assert_eq!(ledger().await, (Status::Sent, 0, 0));

            stripe_shows(&server, "py_two", "pending").await;
            assert_eq!(notify().await, StatusCode::NO_CONTENT);
            let retry = clearing().await.unwrap().remove(0);
            assert_eq!(retry.charge_id, "py_two");
            server.reset().await;
            assert_eq!(source.advance(&retry).await, None);
            assert_eq!(ledger().await, (Status::Sent, 2_500, 0));

            stripe_shows(&server, "py_two", "succeeded").await;
            assert_eq!(source.advance(&retry).await, Some(DebitState::Cleared));
            assert_eq!(ledger().await, (Status::Paid, 0, 2_500));
            assert!(clearing().await.unwrap().is_empty());

            // Nothing is left for this Customer to pay.
            assert_eq!(notify().await, StatusCode::NO_CONTENT);
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_draft_deleted_in_stripe_is_released_and_a_vanished_sent_invoice_is_an_error() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            // A sandbox deployment, so the synthetic test key and the loopback stand-in are accepted.
            let _base = crate::test_support::ScopedEnv::set(&[
                ("NAVIGATOR_ENVIRONMENT", "dev"),
                ("NAVIGATOR_STRIPE_API_BASE", &server.uri()),
            ]);
            for (path, status, body) in [
                ("/v1/account", 200, serde_json::json!({"id": "acct_sample"})),
                ("/v1/invoices/in_gone", 404, serde_json::json!({})),
                ("/v1/invoices/in_gone_sent", 404, serde_json::json!({})),
                (
                    "/v1/invoices/in_sent_there",
                    200,
                    serde_json::json!({
                        "id": "in_sent_there", "livemode": false, "status": "open",
                        "currency": "usd", "total": 2_500, "amount_paid": 0
                    }),
                ),
                (
                    "/v1/events",
                    200,
                    serde_json::json!({
                        "data": [{
                            "id": "evt_synthetic", "type": "invoice.sent", "livemode": false,
                            "data": {"object": {"id": "in_sent_there", "livemode": false}}
                        }],
                        "has_more": false
                    }),
                ),
            ] {
                wiremock::Mock::given(wiremock::matchers::method("GET"))
                    .and(wiremock::matchers::path(path))
                    .respond_with(wiremock::ResponseTemplate::new(status).set_body_json(body))
                    .mount(&server)
                    .await;
            }
            let db = store::application_store::ApplicationStore::uninitialized();
            let (project, firm) = seeded_firm(&db, "stripe deleted draft").await;
            let kms = cloud::FakeKms::new("stripe-deleted-draft");
            store_operating_key(&db, firm, &kms).await;
            let lawyer = store::persons::create(
                &db,
                &store::persons::NewPerson::new(
                    "Deleted Draft Lawyer",
                    "deleted-draft@example.com",
                ),
            )
            .await
            .unwrap()
            .id;
            let draft = |external_id| operating_draft(project.id, firm, lawyer, external_id);

            let gone = draft("in_gone").await;
            refresh(&db, &kms, &gone).await.unwrap();
            let stored = matter_invoices::find(project.id, gone.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, Status::Void);
            assert_eq!(stored.status_reason.as_deref(), Some(DELETED_IN_STRIPE));

            let sent = draft("in_gone_sent").await;
            matter_invoices::set_status(project.id, sent.id, Status::Sent, None)
                .await
                .unwrap();
            let sent = matter_invoices::find(project.id, sent.id)
                .await
                .unwrap()
                .unwrap();
            assert!(refresh(&db, &kms, &sent)
                .await
                .unwrap_err()
                .to_string()
                .contains("no longer has invoice in_gone_sent"));

            // An invoice Stripe already emailed is the client's to see.
            let emailed = draft("in_sent_there").await;
            refresh(&db, &kms, &emailed).await.unwrap();
            let stored = matter_invoices::find(project.id, emailed.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, Status::Sent);
            assert!(stored.client_visible);
        })
        .await;
    }

    #[tokio::test]
    async fn refunds_read_back_as_negative_rows_and_a_dispute_holds_the_status() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = crate::test_support::ScopedEnv::set(&[(
                "NAVIGATOR_STRIPE_API_BASE",
                &server.uri(),
            )]);
            let stripe = billing::stripe::StripeInvoiceClient::new("sk_test_synthetic", false)
                .expect("sandbox client");
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let project = store::test_support::seed_project(&db, "stripe refunds").await;
            let invoice = ledger_invoice(project.id, "in_refunded", Status::Paid).await;
            matter_invoices::record_payment(
                project.id,
                invoice.id,
                None,
                &matter_invoices::NewPayment {
                    amount_cents: 2_500,
                    received_on: Utc::now().date_naive(),
                    source: Source::Stripe,
                    external_id: Some("pi_ok".into()),
                    payer: None,
                    memo: None,
                    client_visible: true,
                },
            )
            .await
            .unwrap();

            mount_refund_mocks(&server).await;

            let dispute_active = read_back(&stripe, &invoice).await;
            assert!(dispute_active, "a live chargeback holds the invoice");
            let refund_rows: Vec<_> = matter_invoices::payments(invoice.id)
                .await
                .unwrap()
                .into_iter()
                .filter(|row| row.amount_cents < 0)
                .collect();
            assert_eq!(
                refund_rows.len(),
                1,
                "only the succeeded refund is recorded"
            );
            assert_eq!(refund_rows[0].external_id.as_deref(), Some("re_ok"));
            assert_eq!(refund_rows[0].amount_cents, -800);
            assert_eq!(
                refund_rows[0].fee_cents, 59,
                "the fee is read at cost off the balance transaction"
            );
            assert_eq!(
                refund_rows[0].memo.as_deref(),
                Some("requested_by_customer")
            );

            // A replay — event or recovery loop — converges on the first row.
            let replay = read_back(&stripe, &invoice).await;
            assert!(replay);
            assert_eq!(
                matter_invoices::payments(invoice.id).await.unwrap().len(),
                2
            );

            // While the dispute is live the invoice holds at disputed; once
            // it resolves, the provider snapshot's own status returns.
            assert_dispute_holds_then_releases(&stripe, project.id, invoice.id).await;
        })
        .await;
    }

    /// Read the invoice's charges, record what left them, and report whether a dispute holds it.
    async fn read_back(
        stripe: &billing::stripe::StripeInvoiceClient<'_>,
        invoice: &MatterInvoice,
    ) -> bool {
        let charges = read_back_charges(stripe, "in_refunded").await;
        record_returns(stripe, invoice, &charges).await.unwrap();
        holds_invoice(&charges)
    }

    /// The invoice's one payment and the charge behind it, which names its payment intent and no invoice.
    async fn mount_charge(server: &wiremock::MockServer, charge: serde_json::Value) {
        for (path, row) in [
            (
                "/v1/invoice_payments",
                serde_json::json!({
                    "id": "inpay_ok", "amount_paid": 2_500, "invoice": "in_refunded",
                    "payment": {"payment_intent": "pi_ok"}, "livemode": false, "currency": "usd",
                    "status": "paid", "status_transitions": {"paid_at": 1_700_000_000}
                }),
            ),
            ("/v1/charges", charge),
        ] {
            wiremock::Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path(path))
                .respond_with(
                    wiremock::ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"data": [row], "has_more": false})),
                )
                .mount(server)
                .await;
        }
    }

    async fn mount_refund_mocks(server: &wiremock::MockServer) {
        mount_charge(
            server,
            serde_json::json!({
                "id": "ch_ok", "payment_intent": "pi_ok", "livemode": false,
                "dispute": {"id": "dp_ok", "amount": 1_700, "created": 1_700_000_000,
                    "status": "needs_response"}
            }),
        )
        .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/v1/refunds"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "data": [
                        // A pending refund is not money moved yet.
                        {"id": "re_pending", "amount": 200, "created": 1_700_000_000,
                         "status": "pending", "charge": "ch_ok", "livemode": false},
                        {"id": "re_ok", "amount": 800, "created": 1_700_000_000,
                         "status": "succeeded", "charge": "ch_ok", "livemode": false,
                         "reason": "requested_by_customer",
                         "balance_transaction": {"fee": 59}}
                    ],
                    "has_more": false
                })),
            )
            .mount(server)
            .await;
    }

    /// A returned ACH debit is a dispute that opens already lost. A full return takes the whole payment back, and
    /// every later event reads it again.
    #[tokio::test]
    async fn a_returned_ach_debit_reopens_the_balance_once_and_holds_the_invoice() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = crate::test_support::ScopedEnv::set(&[(
                "NAVIGATOR_STRIPE_API_BASE",
                &server.uri(),
            )]);
            let stripe = billing::stripe::StripeInvoiceClient::new("sk_test_synthetic", false)
                .expect("sandbox client");
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let project = store::test_support::seed_project(&db, "stripe returned debit").await;
            let invoice = ledger_invoice(project.id, "in_refunded", Status::Paid).await;
            mount_charge(
                &server,
                serde_json::json!({
                    "id": "py_ach", "payment_intent": "pi_ok", "livemode": false,
                    "dispute": {"id": "du_returned", "amount": 2_500, "created": 1_700_000_000,
                        "status": "lost", "reason": "debit_not_authorized",
                        "balance_transactions": [{"fee": 1_500}]}
                }),
            )
            .await;
            wiremock::Mock::given(wiremock::matchers::path("/v1/refunds"))
                .respond_with(
                    wiremock::ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"data": [], "has_more": false})),
                )
                .mount(&server)
                .await;
            for _ in 0..2 {
                let charges = read_back_charges(&stripe, "in_refunded").await;
                apply_snapshot(
                    &stripe,
                    &invoice,
                    &snapshot("in_refunded", "paid", 2_500, 2_500),
                    false,
                    holds_invoice(&charges),
                )
                .await
                .unwrap();
                record_returns(&stripe, &invoice, &charges).await.unwrap();
            }
            let rows: Vec<_> = matter_invoices::payments(invoice.id)
                .await
                .unwrap()
                .into_iter()
                .map(|row| {
                    (
                        row.external_id.unwrap_or_default(),
                        row.amount_cents,
                        row.fee_cents,
                    )
                })
                .collect();
            assert_eq!(rows.len(), 2, "{rows:?}");
            assert!(rows.contains(&("du_returned".to_owned(), -2_500, 1_500)));
            let held = matter_invoices::find(project.id, invoice.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(held.status, Status::Disputed);
            assert_eq!(held.balance_due_cents(), 2_500);
        })
        .await;
    }

    /// While the dispute is live the invoice holds at disputed; once it
    /// resolves, the provider snapshot's own status returns.
    async fn assert_dispute_holds_then_releases(
        stripe: &billing::stripe::StripeInvoiceClient<'_>,
        project_id: uuid::Uuid,
        invoice_id: uuid::Uuid,
    ) {
        let stored = matter_invoices::find(project_id, invoice_id)
            .await
            .unwrap()
            .unwrap();
        apply_snapshot(
            stripe,
            &stored,
            &snapshot("in_refunded", "paid", 2_500, 0),
            false,
            true,
        )
        .await
        .unwrap();
        assert_eq!(
            matter_invoices::find(project_id, invoice_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            Status::Disputed
        );
        let held = matter_invoices::find(project_id, invoice_id)
            .await
            .unwrap()
            .unwrap();
        apply_snapshot(
            stripe,
            &held,
            &snapshot("in_refunded", "paid", 2_500, 0),
            false,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            matter_invoices::find(project_id, invoice_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            Status::Paid
        );
    }

    /// A dispute names only its charge, so the ledger payment finds the
    /// invoice; an unreadable ledger asks Stripe to retry.
    #[tokio::test]
    async fn a_dispute_finds_its_invoice_through_the_recorded_payment() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, firm) = seeded_firm(&db, "stripe dispute").await;
            let invoice = ledger_invoice(project.id, "in_disputed", Status::Paid).await;
            matter_invoices::record_payment(
                project.id,
                invoice.id,
                None,
                &matter_invoices::NewPayment {
                    amount_cents: 2_500,
                    received_on: Utc::now().date_naive(),
                    source: Source::Stripe,
                    external_id: Some("ch_recorded_sample".into()),
                    payer: None,
                    memo: None,
                    client_visible: true,
                },
            )
            .await
            .unwrap();
            let owned = test_webhook_secret();
            let state = state_with_webhook_secret(db, firm, &owned).await;
            let body = serde_json::to_vec(&serde_json::json!({
                "type": "charge.dispute.created",
                "account": "acct_sample",
                "livemode": livemode(),
                "data": { "object": { "id": "dp_sample", "charge": "ch_recorded_sample" } }
            }))
            .unwrap();
            let signature = sign(&owned, &body, Utc::now().timestamp());
            store::test_support::hide_table(&pg, "matter_invoice_payment").await;
            let unread = post(&state, firm, "acct_sample", &body, Some(&signature)).await;
            store::test_support::restore_table(&pg, "matter_invoice_payment").await;
            assert_eq!(unread, StatusCode::SERVICE_UNAVAILABLE);
            // The Firm holds no Stripe key, so the matched invoice cannot be
            // read back yet and the event stays with Stripe for a retry.
            let matched = post(&state, firm, "acct_sample", &body, Some(&signature)).await;
            assert_eq!(matched, StatusCode::SERVICE_UNAVAILABLE);
            let stored = matter_invoices::find(project.id, invoice.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.status, Status::Paid);
        })
        .await;
    }

    /// A refund list that cannot be read records nothing now and is not an
    /// error: the next refresh reads it again.
    #[tokio::test]
    async fn an_unreadable_refund_list_records_no_refund() {
        let _guard = STRIPE_ENV.lock().await;
        store::test_support::with_postgres(async {
            let server = wiremock::MockServer::start().await;
            let _base = crate::test_support::ScopedEnv::set(&[(
                "NAVIGATOR_STRIPE_API_BASE",
                &server.uri(),
            )]);
            let stripe = billing::stripe::StripeInvoiceClient::new("sk_test_synthetic", false)
                .expect("sandbox client");
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let project = store::test_support::seed_project(&db, "stripe refund outage").await;
            let invoice = ledger_invoice(project.id, "in_refunded", Status::Paid).await;
            wiremock::Mock::given(wiremock::matchers::path("/v1/refunds"))
                .respond_with(wiremock::ResponseTemplate::new(500))
                .with_priority(1)
                .mount(&server)
                .await;
            mount_refund_mocks(&server).await;
            let disputed = read_back(&stripe, &invoice).await;
            assert!(disputed);
            assert!(matter_invoices::payments(invoice.id)
                .await
                .unwrap()
                .is_empty());
        })
        .await;
    }
}
