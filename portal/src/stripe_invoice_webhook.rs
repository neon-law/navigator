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

fn matching_invoice<'a>(
    event: &'a Value,
    account: &str,
    livemode: bool,
) -> Result<Option<(&'a str, bool)>, StatusCode> {
    let invalid = StatusCode::BAD_REQUEST;
    if event["livemode"].as_bool() != Some(livemode)
        || (!event["account"].is_null() && event["account"].as_str() != Some(account))
    {
        return Err(invalid);
    }
    let kind = event["type"].as_str().ok_or(invalid)?;
    let object = &event["data"]["object"];
    let id = object["id"].as_str().ok_or(invalid)?;
    let invoice = match kind {
        "invoice_payment.paid" => match &object["invoice"] {
            Value::Null => None,
            Value::String(invoice) => Some(invoice.as_str()),
            _ => return Err(invalid),
        },
        "invoice.created"
        | "invoice.finalized"
        | "invoice.sent"
        | "invoice.paid"
        | "invoice.payment_failed"
        | "invoice.payment_succeeded"
        | "invoice.voided"
        | "invoice.marked_uncollectible" => Some(id),
        _ => None,
    };
    Ok(invoice.map(|id| (id, kind == "invoice.sent")))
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
    for account in [Account::Operating, Account::Nevada] {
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
            secrets.push(secret.expose_for_provider_call().to_owned());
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
    let (id, confirmed_sent) =
        match matching_invoice(&event, &account, mode == store::firm_secrets::Mode::Live) {
            Ok(Some(notification)) => notification,
            Ok(None) => return StatusCode::NO_CONTENT,
            Err(status) => return status,
        };
    let result = async {
        let invoice = matter_invoices::for_stripe_account(&account, id).await?;
        let project = match &invoice {
            Some(invoice) => {
                store::projects::find_by_id(&state.application_store, invoice.project_id).await?
            }
            None => None,
        };
        // A Firm's signature refreshes only that Firm's invoices.
        if let Some(invoice) = invoice.filter(|_| project.is_some_and(|p| p.firm_id == Some(firm)))
        {
            refresh(
                &state.application_store,
                state.runtime_kms.as_ref(),
                &invoice,
                confirmed_sent,
            )
            .await?;
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if result.is_ok() {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

pub(crate) async fn refresh(
    store: &store::application_store::ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    invoice: &MatterInvoice,
    confirmed_sent: bool,
) -> anyhow::Result<()> {
    let id = invoice
        .external_id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("invoice has no provider id"))?;
    let mut key = None;
    let stripe =
        crate::matter_invoice_api::client_for(store, kms, &mut key, invoice.project_id, invoice)
            .await?;
    let snapshot = stripe.invoice_snapshot(id).await?;
    apply_snapshot(&stripe, invoice, &snapshot, confirmed_sent).await?;
    Ok(())
}

pub(crate) async fn apply_snapshot(
    stripe: &billing::stripe::StripeInvoiceClient<'_>,
    invoice: &MatterInvoice,
    snapshot: &billing::stripe::SentInvoice,
    confirmed_sent: bool,
) -> Result<(), InvoiceError> {
    if snapshot.total != invoice.amount_cents {
        return Err(matter_invoices::MatterInvoiceError::Conflict(
            "Stripe total differs from ledger",
        )
        .into());
    }
    let status = match snapshot.status.as_str() {
        "draft" => return Ok(()),
        "open"
            if invoice.status == Status::Draft && snapshot.amount_paid == 0 && !confirmed_sent =>
        {
            return Ok(());
        }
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
                        client_visible: invoice.client_visible,
                    },
                )
                .await?;
            }
        }
    }
    matter_invoices::reconcile_stripe_status(invoice, status).await?;
    Ok(())
}

pub(crate) struct NightlySource(pub AppState);

#[async_trait::async_trait]
impl workflows::dbos_engine::invoice_reconciliation::Source for NightlySource {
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
            false,
        )
        .await
        .is_ok()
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
            Ok(Some(("in_sample", true)))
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
            Ok(Some(("in_sample", false)))
        );
        event["data"]["object"]["invoice"] = Value::from(true);
        assert_eq!(
            matching_invoice(&event, "acct_sample", false),
            Err(StatusCode::BAD_REQUEST)
        );
    }
}
