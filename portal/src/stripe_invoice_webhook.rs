//! Signed Stripe notifications refresh the canonical Matter Invoice ledger.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use store::matter_invoices::{self, MatterInvoice, NewPayment, Source, Status};

use crate::AppState;

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    livemode: bool,
    account: Option<String>,
    data: EventData,
}

#[derive(Deserialize)]
struct EventData {
    object: EventObject,
}

#[derive(Deserialize)]
struct EventObject {
    id: String,
    invoice: Option<String>,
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

pub(crate) async fn webhook(
    State(state): State<AppState>,
    Path(account): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let secrets = std::env::var("NAVIGATOR_STRIPE_WEBHOOK_SECRETS")
        .ok()
        .and_then(|value| {
            serde_json::from_str::<std::collections::HashMap<String, String>>(&value).ok()
        });
    let Some(secret) = secrets
        .as_ref()
        .and_then(|secrets| secrets.get(&account))
        .filter(|value| value.starts_with("whsec_"))
    else {
        return StatusCode::NOT_FOUND;
    };
    let header = headers
        .get("stripe-signature")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !valid_signature(secret, header, &body, Utc::now().timestamp()) {
        return StatusCode::UNAUTHORIZED;
    }
    let Ok(event) = serde_json::from_slice::<Event>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    if event
        .account
        .as_deref()
        .is_some_and(|actual| actual != account)
        || !matches!(store::firm_secrets::stripe_mode(), Ok(mode) if event.livemode == (mode == store::firm_secrets::Mode::Live))
    {
        return StatusCode::BAD_REQUEST;
    }
    let id = match event.kind.as_str() {
        "invoice_payment.paid" => event.data.object.invoice,
        "invoice.created"
        | "invoice.finalized"
        | "invoice.sent"
        | "invoice.paid"
        | "invoice.payment_failed"
        | "invoice.payment_succeeded"
        | "invoice.voided"
        | "invoice.marked_uncollectible" => Some(event.data.object.id),
        _ => None,
    };
    let Some(id) = id else {
        return StatusCode::NO_CONTENT;
    };
    let result = async {
        if let Some(invoice) = matter_invoices::for_stripe_account(&account, &id).await? {
            refresh(
                &state.application_store,
                state.runtime_kms.as_ref(),
                &invoice,
                event.kind == "invoice.sent",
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
    anyhow::ensure!(
        snapshot.total == invoice.amount_cents,
        "Stripe total differs from ledger"
    );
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
        _ => anyhow::bail!("unknown Stripe invoice status"),
    };
    if snapshot.amount_paid > 0 && invoice.status != Status::Void {
        for payment in stripe.invoice_payments(id).await? {
            // Out-of-band funds are recorded by the lawyer in the ledger.
            let Some(reference) = payment.payment.payment_intent.or(payment.payment.charge) else {
                continue;
            };
            let received_on = DateTime::from_timestamp(payment.status_transitions.paid_at, 0)
                .ok_or_else(|| anyhow::anyhow!("invalid Stripe payment date"))?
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
        let mut mac = Hmac::<Sha256>::new_from_slice(b"whsec_synthetic").unwrap();
        mac.update(b"1000.{}");
        let signature = format!(
            "t=1000,v1=00,v1={}",
            hex::encode(mac.finalize().into_bytes())
        );
        assert!(valid_signature("whsec_synthetic", &signature, b"{}", 1100));
        assert!(!valid_signature(
            "whsec_synthetic",
            &signature,
            b"{ }",
            1100
        ));
        assert!(!valid_signature("whsec_synthetic", &signature, b"{}", 1301));
        assert!(!valid_signature("whsec_wrong", &signature, b"{}", 1100));
    }
}
