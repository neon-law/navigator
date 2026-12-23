//! Hosted Checkout for a one-time Credit Top-Up, and the read that confirms
//! it paid in full and what Stripe charged to process it.

use reqwest::Method;
use serde::Deserialize;
use uuid::Uuid;

use super::{
    provider_error, stripe_identifier, trusted_stripe_url, CheckoutSession, StripeInvoiceClient,
};
use crate::BillingError;

/// The server-owned top-up presented by hosted Checkout: the credit and, as
/// its own line, Stripe's processing fee at cost.
pub struct TopUpCheckout<'a> {
    pub purchase_id: Uuid,
    pub email: &'a str,
    pub top_up_cents: i64,
    pub fee_cents: i64,
    /// Where Checkout returns the client, paid or not.
    pub return_url: &'a str,
}

/// What Stripe reports for a top-up's Checkout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopUpState {
    /// Not paid yet.
    Open,
    /// Checkout expired unpaid.
    Expired,
    /// Paid in full in USD; `fee_cents` is the fee on its balance transaction.
    Paid { fee_cents: i64 },
}

#[derive(Deserialize)]
struct PaidSession {
    id: String,
    livemode: bool,
    status: String,
    payment_status: String,
    client_reference_id: String,
    amount_total: Option<i64>,
    currency: Option<String>,
    payment_intent: Option<PaymentIntent>,
}

#[derive(Deserialize)]
struct PaymentIntent {
    latest_charge: Option<Charge>,
}

#[derive(Deserialize)]
struct Charge {
    balance_transaction: Option<BalanceTransaction>,
}

#[derive(Deserialize)]
struct BalanceTransaction {
    fee: i64,
    currency: String,
}

impl StripeInvoiceClient<'_> {
    /// Host a one-time top-up payment at Stripe; the application never
    /// handles card data.
    ///
    /// # Errors
    ///
    /// A non-positive line, or a Checkout Stripe returns that is not the open
    /// session this request asked for.
    pub async fn create_top_up_checkout(
        &self,
        top_up: &TopUpCheckout<'_>,
    ) -> Result<CheckoutSession, BillingError> {
        if top_up.top_up_cents <= 0 || top_up.fee_cents < 0 {
            return Err(provider_error("top-up amount missing"));
        }
        let fields = [
            ("mode", "payment".to_string()),
            ("client_reference_id", top_up.purchase_id.to_string()),
            ("customer_email", top_up.email.to_string()),
            ("payment_method_types[0]", "card".to_string()),
            ("line_items[0][quantity]", "1".to_string()),
            ("line_items[0][price_data][currency]", "usd".to_string()),
            (
                "line_items[0][price_data][unit_amount]",
                top_up.top_up_cents.to_string(),
            ),
            (
                "line_items[0][price_data][product_data][name]",
                "Workspace credit".to_string(),
            ),
            ("line_items[1][quantity]", "1".to_string()),
            ("line_items[1][price_data][currency]", "usd".to_string()),
            (
                "line_items[1][price_data][unit_amount]",
                top_up.fee_cents.to_string(),
            ),
            (
                "line_items[1][price_data][product_data][name]",
                "Card processing fee, Stripe's charge at cost".to_string(),
            ),
            (
                "payment_intent_data[metadata][navigator_purchase_id]",
                top_up.purchase_id.to_string(),
            ),
            ("success_url", top_up.return_url.to_string()),
            ("cancel_url", top_up.return_url.to_string()),
        ];
        let borrowed: Vec<_> = fields
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect();
        let session: CheckoutSession = self
            .call(
                Method::POST,
                "checkout/sessions",
                Some(&format!("{}/top-up", top_up.purchase_id)),
                &borrowed,
            )
            .await?;
        if session.livemode != self.live_mode()
            || session.client_reference_id != top_up.purchase_id.to_string()
            || !session.id.starts_with("cs_")
            || session.status != "open"
            || !session
                .url
                .as_deref()
                .is_some_and(|url| trusted_stripe_url(url, "checkout.stripe.com"))
        {
            return Err(provider_error("Stripe returned an invalid checkout"));
        }
        Ok(session)
    }

    /// Read a top-up's Checkout `id`, bound to `purchase_id`, expecting a
    /// payment of `total_cents` in USD.
    ///
    /// # Errors
    ///
    /// A session that is not this Purchase's, a paid total or currency other
    /// than the one asked for, or a paid session with no fee to read.
    pub async fn top_up_state(
        &self,
        id: &str,
        purchase_id: Uuid,
        total_cents: i64,
    ) -> Result<TopUpState, BillingError> {
        if !stripe_identifier(id, "cs_") {
            return Err(provider_error("invalid checkout identity"));
        }
        let session: PaidSession = self
            .call(
                Method::GET,
                &format!("checkout/sessions/{id}"),
                None,
                &[(
                    "expand[]",
                    "payment_intent.latest_charge.balance_transaction",
                )],
            )
            .await?;
        if session.id != id
            || session.livemode != self.live_mode()
            || session.client_reference_id != purchase_id.to_string()
        {
            return Err(provider_error("checkout identity mismatch"));
        }
        if session.status == "expired" {
            return Ok(TopUpState::Expired);
        }
        if session.status != "complete" || session.payment_status != "paid" {
            return Ok(TopUpState::Open);
        }
        if session.amount_total != Some(total_cents) || session.currency.as_deref() != Some("usd") {
            return Err(provider_error("top-up paid a different amount"));
        }
        let fee = session
            .payment_intent
            .and_then(|intent| intent.latest_charge)
            .and_then(|charge| charge.balance_transaction)
            .filter(|transaction| transaction.currency == "usd" && transaction.fee >= 0)
            .ok_or_else(|| provider_error("top-up fee unavailable"))?;
        Ok(TopUpState::Paid { fee_cents: fee.fee })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::Url;
    use serde_json::json;
    use wiremock::{
        matchers::{method, path, query_param},
        Mock, MockServer, ResponseTemplate,
    };

    fn client(server: &MockServer) -> StripeInvoiceClient<'static> {
        let mut stripe = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
        stripe.base = Url::parse(&format!("{}/v1/", server.uri())).unwrap();
        stripe
    }

    fn offer(purchase: Uuid) -> TopUpCheckout<'static> {
        TopUpCheckout {
            purchase_id: purchase,
            email: "client@example.com",
            top_up_cents: 1_000,
            fee_cents: 61,
            return_url: "https://app.example/projects/sample/workspace",
        }
    }

    #[tokio::test]
    async fn checkout_charges_the_credit_and_the_fee_as_separate_lines() {
        let server = MockServer::start().await;
        let purchase = Uuid::now_v7();
        Mock::given(method("POST"))
            .and(path("/v1/checkout/sessions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"cs_test_top_up", "livemode":false, "status":"open", "payment_status":"unpaid",
                "client_reference_id":purchase.to_string(), "customer":null, "subscription":null,
                "url":"https://checkout.stripe.com/c/pay/cs_test_top_up"})))
            .expect(1)
            .mount(&server)
            .await;
        let session = client(&server)
            .create_top_up_checkout(&offer(purchase))
            .await
            .unwrap();
        assert!(session.payment_url().is_some());
        let request = &server.received_requests().await.unwrap()[0];
        let body = std::str::from_utf8(&request.body).unwrap();
        let fields: std::collections::HashMap<_, _> =
            Url::parse(&format!("https://example.com/?{body}"))
                .unwrap()
                .query_pairs()
                .into_owned()
                .collect();
        assert_eq!(fields["mode"], "payment");
        assert_eq!(fields["line_items[0][price_data][unit_amount]"], "1000");
        assert_eq!(fields["line_items[1][price_data][unit_amount]"], "61");
        assert_eq!(fields["client_reference_id"], purchase.to_string());
        assert!(request.headers.contains_key("idempotency-key"));
    }

    fn paid(purchase: Uuid, status: &str, total: i64, fee: Option<i64>) -> serde_json::Value {
        json!({"id":"cs_test_top_up", "livemode":false, "status":status,
            "payment_status": if status == "complete" { "paid" } else { "unpaid" },
            "client_reference_id":purchase.to_string(), "amount_total":total, "currency":"usd",
            "payment_intent": fee.map(|fee| json!({"latest_charge":{"balance_transaction":{"fee":fee,"currency":"usd"}}}))})
    }

    async fn state(body: serde_json::Value, purchase: Uuid) -> Result<TopUpState, BillingError> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/checkout/sessions/cs_test_top_up"))
            .and(query_param(
                "expand[]",
                "payment_intent.latest_charge.balance_transaction",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        client(&server)
            .top_up_state("cs_test_top_up", purchase, 1_061)
            .await
    }

    #[tokio::test]
    async fn only_a_full_payment_of_this_purchase_reads_as_paid_with_stripes_fee() {
        let purchase = Uuid::now_v7();
        assert_eq!(
            state(paid(purchase, "complete", 1_061, Some(61)), purchase)
                .await
                .unwrap(),
            TopUpState::Paid { fee_cents: 61 }
        );
        assert_eq!(
            state(paid(purchase, "open", 1_061, None), purchase)
                .await
                .unwrap(),
            TopUpState::Open
        );
        assert_eq!(
            state(paid(purchase, "expired", 1_061, None), purchase)
                .await
                .unwrap(),
            TopUpState::Expired
        );
        assert!(state(paid(purchase, "complete", 1_000, Some(59)), purchase)
            .await
            .is_err());
        assert!(state(paid(purchase, "complete", 1_061, None), purchase)
            .await
            .is_err());
        assert!(
            state(paid(purchase, "complete", 1_061, Some(61)), Uuid::now_v7())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn an_empty_top_up_and_a_foreign_checkout_are_refused() {
        let server = MockServer::start().await;
        let purchase = Uuid::now_v7();
        let stripe = client(&server);
        let empty = TopUpCheckout {
            top_up_cents: 0,
            ..offer(purchase)
        };
        let error = stripe.create_top_up_checkout(&empty).await.err().unwrap();
        assert!(error.to_string().contains("top-up amount missing"));
        let error = stripe
            .top_up_state("pi_other", purchase, 1_061)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("invalid checkout identity"));
        assert!(server.received_requests().await.unwrap().is_empty());

        Mock::given(method("POST"))
            .and(path("/v1/checkout/sessions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"cs_test_top_up", "livemode":false, "status":"open", "payment_status":"unpaid",
                "client_reference_id":Uuid::now_v7().to_string(), "customer":null, "subscription":null,
                "url":"https://checkout.stripe.com/c/pay/cs_test_top_up"})))
            .mount(&server)
            .await;
        let error = stripe
            .create_top_up_checkout(&offer(purchase))
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("invalid checkout"));
    }
}
