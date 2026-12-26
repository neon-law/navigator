//! Stripe draft invoices and hosted subscriptions on the account authenticated by a Firm's own key.

use reqwest::{Client, Method, Url};
use serde::Deserialize;
use uuid::Uuid;

use crate::{BillingError, InvoiceId, InvoiceRequest};

mod top_up;
pub use top_up::{TopUpCheckout, TopUpState};

pub struct StripeInvoiceClient<'a> {
    client: Client,
    base: Url,
    key: &'a str,
    connected_trust: Option<String>,
}

#[derive(Deserialize)]
struct Account {
    id: String,
}

#[derive(Deserialize)]
struct StripeObject {
    id: String,
    livemode: bool,
}

#[derive(Debug, Deserialize)]
pub struct Customer {
    pub id: String,
    #[serde(default)]
    livemode: bool,
    #[serde(default)]
    deleted: bool,
    pub name: Option<String>,
    pub email: Option<String>,
    #[serde(default)]
    metadata: std::collections::BTreeMap<String, String>,
}

impl Customer {
    #[must_use]
    pub fn person_id(&self) -> Option<Uuid> {
        self.metadata.get("navigator_person_id")?.parse().ok()
    }
}

#[derive(Deserialize)]
struct Invoice {
    id: String,
    livemode: bool,
    auto_advance: bool,
    status: String,
    currency: String,
    total: i64,
    #[serde(default)]
    subtotal: i64,
}

/// A lawyer-composed invoice for [`StripeInvoiceClient::create_composed_draft`].
pub struct ComposedDraft<'a> {
    pub request: &'a InvoiceRequest,
    pub customer: &'a str,
    pub promotion_code: Option<&'a str>,
    pub memo: Option<&'a str>,
    pub payment_methods: PaymentMethods,
}

/// What a lawyer changes on an unsent draft through [`StripeInvoiceClient::update_draft`]. An absent field keeps
/// what the draft has.
pub struct DraftEdit<'a> {
    pub due_date: Option<chrono::NaiveDate>,
    /// The memo the client sees; an empty memo clears it.
    pub memo: Option<&'a str>,
    /// The lines that replace the draft's lines.
    pub lines: Option<&'a [crate::InvoiceLine]>,
    /// A promotion code discounts the draft, so its lines sum to the subtotal.
    pub discounted: bool,
}

/// How a client may pay a matter invoice. Every invoice names its methods; without them, Stripe offers every method
/// the account's dashboard enables, cards and pay-later included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaymentMethods {
    #[default]
    AchOnly,
    AchOrCard,
}

impl PaymentMethods {
    const fn fields(self) -> &'static [(&'static str, &'static str)] {
        const ACH_OR_CARD: &[(&str, &str)] = &[
            (
                "payment_settings[payment_method_types][0]",
                "us_bank_account",
            ),
            ("payment_settings[payment_method_types][1]", "card"),
        ];
        match self {
            Self::AchOnly => ACH_OR_CARD.split_at(1).0,
            Self::AchOrCard => ACH_OR_CARD,
        }
    }
}

fn provider_error(message: &str) -> BillingError {
    BillingError::Provider(message.to_owned())
}

/// The Unix second at which an invoice's due day ends.
fn due_at_day_end(request: &InvoiceRequest) -> Result<String, BillingError> {
    let due = request
        .due_date
        .ok_or_else(|| provider_error("invoice due date missing"))?;
    let day_start = due.and_time(chrono::NaiveTime::MIN).and_utc().timestamp();
    Ok((day_start + 86_399).to_string())
}

/// A sandbox client may talk to a local Stripe stand-in (an end-to-end test
/// or `stripe-mock`). Live keys always reach Stripe itself, and the override
/// names only a loopback host, so a key is never sent elsewhere.
const API_BASE_VAR: &str = "NAVIGATOR_STRIPE_API_BASE";

fn api_base(live: bool, local: Option<&str>) -> Result<Url, BillingError> {
    let base = match local.filter(|_| !live) {
        Some(local) => Url::parse(local)
            .ok()
            .filter(|url| {
                let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
                loopback && url.scheme() == "http"
            })
            .and_then(|url| url.join("v1/").ok()),
        None => Url::parse("https://api.stripe.com/v1/").ok(),
    };
    base.ok_or_else(|| provider_error("Stripe API configuration invalid"))
}

fn http_client(builder: reqwest::ClientBuilder) -> Result<Client, BillingError> {
    builder
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|_| provider_error("Stripe client unavailable"))
}

impl<'a> StripeInvoiceClient<'a> {
    pub fn new(key: &'a str, live: bool) -> Result<Self, BillingError> {
        let key = key.trim();
        let valid_prefix = if live {
            key.starts_with("sk_live_") || key.starts_with("rk_live_")
        } else {
            key.starts_with("sk_test_") || key.starts_with("rk_test_")
        };
        if !valid_prefix {
            return Err(provider_error(
                "Stripe billing credential is missing or has the wrong mode",
            ));
        }
        Ok(Self {
            client: http_client(Client::builder())?,
            base: api_base(live, std::env::var(API_BASE_VAR).ok().as_deref())?,
            key,
            connected_trust: None,
        })
    }

    /// Scope every request, including customer creation, to a reviewed trust account.
    pub async fn on_connected_trust(mut self, id: &str) -> Result<Self, BillingError> {
        if !stripe_identifier(id, "acct_") || self.account_id().await? == id {
            return Err(provider_error(
                "a separate connected trust account is required",
            ));
        }
        self.connected_trust = Some(id.to_string());
        if self.account_id().await? != id {
            return Err(provider_error("Stripe trust account identity mismatch"));
        }
        Ok(self)
    }

    pub async fn account_id(&self) -> Result<String, BillingError> {
        let account: Account = self.call(Method::GET, "account", None, &[]).await?;
        if !account.id.starts_with("acct_") {
            return Err(provider_error(
                "Stripe returned an invalid account identity",
            ));
        }
        Ok(account.id)
    }

    /// Create or refresh this Person's Customer on the authenticated account.
    /// Reuse the same create key for every concurrent or retried draft.
    pub async fn ensure_customer(
        &self,
        saved: Option<&str>,
        key: &str,
        (person, name, email): (Uuid, &str, &str),
    ) -> Result<String, BillingError> {
        if let Some(saved) = saved {
            let customer = self.customer(saved).await?;
            if !customer.deleted {
                self.refresh_customer(&customer, (person, name, email))
                    .await?;
                return Ok(customer.id);
            }
        }
        let person_id = person.to_string();
        let customer: StripeObject = self
            .call(
                Method::POST,
                "customers",
                Some(key),
                &[
                    ("name", name),
                    ("email", email),
                    ("metadata[navigator_person_id]", &person_id),
                ],
            )
            .await?;
        if customer.livemode != self.live_mode() || !stripe_identifier(&customer.id, "cus_") {
            return Err(provider_error("Stripe returned an invalid customer"));
        }
        Ok(customer.id)
    }

    async fn customer(&self, id: &str) -> Result<Customer, BillingError> {
        if !stripe_identifier(id, "cus_") {
            return Err(provider_error("Stripe customer identity invalid"));
        }
        let customer: Customer = self
            .call(Method::GET, &format!("customers/{id}"), None, &[])
            .await?;
        if customer.id != id || (!customer.deleted && customer.livemode != self.live_mode()) {
            return Err(provider_error("Stripe customer identity mismatch"));
        }
        Ok(customer)
    }

    /// Refresh a known, existing Customer. Person updates never create a Customer.
    pub async fn sync_customer(
        &self,
        id: &str,
        person: (Uuid, &str, &str),
    ) -> Result<(), BillingError> {
        let customer = self.customer(id).await?;
        if customer.deleted {
            return Err(provider_error("Stripe customer was deleted"));
        }
        self.refresh_customer(&customer, person).await
    }

    async fn refresh_customer(
        &self,
        customer: &Customer,
        (person, name, email): (Uuid, &str, &str),
    ) -> Result<(), BillingError> {
        if customer.metadata.contains_key("navigator_person_id")
            && customer.person_id() != Some(person)
        {
            return Err(provider_error("Stripe customer belongs to another Person"));
        }
        if customer.name.as_deref() == Some(name)
            && customer.email.as_deref() == Some(email)
            && customer.person_id() == Some(person)
        {
            return Ok(());
        }
        let person_id = person.to_string();
        let updated: Customer = self
            .call(
                Method::POST,
                &format!("customers/{}", customer.id),
                Some(&format!("{person}/identity/{}", Uuid::new_v4())),
                &[
                    ("name", name),
                    ("email", email),
                    ("metadata[navigator_person_id]", &person_id),
                ],
            )
            .await?;
        if updated.deleted
            || updated.livemode != self.live_mode()
            || updated.id != customer.id
            || updated.name.as_deref() != Some(name)
            || updated.email.as_deref() != Some(email)
            || updated.person_id() != Some(person)
        {
            return Err(provider_error(
                "Stripe did not confirm the updated customer",
            ));
        }
        Ok(())
    }

    /// Read the account's Customers. Stripe anchors each page on the previous Customer.
    pub async fn list_customers(&self) -> Result<Vec<Customer>, BillingError> {
        #[derive(Deserialize)]
        struct Page {
            has_more: bool,
            data: Vec<Customer>,
        }
        let mut rows = Vec::new();
        let mut after: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1_000 {
            let mut fields = vec![("limit", "100")];
            if let Some(id) = &after {
                fields.push(("starting_after", id));
            }
            let page: Page = self.call(Method::GET, "customers", None, &fields).await?;
            for customer in &page.data {
                if customer.deleted
                    || customer.livemode != self.live_mode()
                    || !stripe_identifier(&customer.id, "cus_")
                    || !seen.insert(customer.id.clone())
                {
                    return Err(provider_error(
                        "Stripe Customer list returned invalid or repeated rows",
                    ));
                }
            }
            after = page.data.last().map(|customer| customer.id.clone());
            rows.extend(page.data);
            if !page.has_more {
                return Ok(rows);
            }
            if after.is_none() {
                return Err(provider_error("Stripe Customer pagination did not advance"));
            }
        }
        Err(provider_error(
            "Stripe Customer list exceeded its page limit",
        ))
    }

    /// Create and confirm an unsent draft for a known customer. All writes
    /// use the batch's stable key and attach items to their invoice.
    pub async fn create_draft(
        &self,
        batch: Uuid,
        request: &InvoiceRequest,
        customer: &str,
    ) -> Result<InvoiceId, BillingError> {
        let due = due_at_day_end(request)?;
        self.create_draft_for_customer(batch, request, customer, &due)
            .await
    }

    /// A lawyer-composed draft (LAW-506): its lines (a negative line is a
    /// discount, write-off, or credit with its reason), an optional
    /// promotion code, and the memo the client sees. Nothing is sent.
    pub async fn create_composed_draft(
        &self,
        key: Uuid,
        draft: &ComposedDraft<'_>,
    ) -> Result<InvoiceId, BillingError> {
        let promotion = match draft.promotion_code {
            Some(code) => Some(self.promotion_code(code).await?),
            None => None,
        };
        let due = due_at_day_end(draft.request)?;
        let mut extra = vec![("metadata[navigator_invoice_id]", key.to_string())];
        if let Some(memo) = draft.memo {
            extra.push(("description", memo.to_owned()));
        }
        if let Some(promotion) = promotion {
            extra.push(("discounts[0][promotion_code]", promotion));
        }
        self.draft_with(
            key,
            draft.request,
            draft.customer,
            &due,
            &extra,
            draft.payment_methods,
        )
        .await
    }

    /// The active promotion code's id for a code the client was given.
    async fn promotion_code(&self, code: &str) -> Result<String, BillingError> {
        #[derive(Deserialize)]
        struct Codes {
            data: Vec<StripeObject>,
        }
        if code.is_empty()
            || code.len() > 64
            || !code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(provider_error("coupon code invalid"));
        }
        let codes: Codes = self
            .call(
                Method::GET,
                &format!("promotion_codes?code={code}&active=true&limit=1"),
                None,
                &[],
            )
            .await?;
        codes
            .data
            .into_iter()
            .find(|found| {
                found.livemode == self.live_mode() && stripe_identifier(&found.id, "promo_")
            })
            .map(|found| found.id)
            .ok_or_else(|| provider_error("no active coupon has that code"))
    }

    /// Finalize a reviewed draft and send it, payable only by `methods`
    /// however the draft was made. A zero-balance invoice is finalized as a record
    /// (Stripe marks it paid) and never sent.
    pub async fn finalize_and_send(
        &self,
        key: Uuid,
        id: &str,
        expected_total: Option<i64>,
        methods: PaymentMethods,
    ) -> Result<SentInvoice, BillingError> {
        if !stripe_identifier(id, "in_") {
            return Err(provider_error("invalid invoice identity"));
        }
        let _: StripeObject = self
            .call(
                Method::POST,
                &format!("invoices/{id}"),
                Some(&format!("{key}/ach")),
                methods.fields(),
            )
            .await?;
        let finalized: SentInvoice = self
            .call(
                Method::POST,
                &format!("invoices/{id}/finalize"),
                Some(&format!("{key}/finalize")),
                &[("auto_advance", "false")],
            )
            .await?;
        if finalized.id != id
            || finalized.livemode != self.live_mode()
            || finalized.status == "draft"
        {
            return Err(provider_error(
                "Finalized Stripe invoice does not match the request",
            ));
        }
        if expected_total
            .is_some_and(|cents| finalized.total != cents || finalized.currency != "usd")
        {
            return Err(provider_error(
                "Replacement balance differs from the reviewed invoice",
            ));
        }
        let sent = if finalized.total == 0 {
            finalized
        } else {
            self.call(
                Method::POST,
                &format!("invoices/{id}/send"),
                Some(&format!("{key}/send")),
                &[],
            )
            .await?
        };
        if sent.id != id || sent.livemode != self.live_mode() || sent.status == "draft" {
            return Err(provider_error("Stripe invoice does not match the request"));
        }
        Ok(sent)
    }

    /// Void a sent invoice, or mark it uncollectible, under `key`.
    pub async fn close_invoice(
        &self,
        key: Uuid,
        id: &str,
        uncollectible: bool,
    ) -> Result<(), BillingError> {
        if !stripe_identifier(id, "in_") {
            return Err(provider_error("invalid invoice identity"));
        }
        let (verb, expected) = if uncollectible {
            ("mark_uncollectible", "uncollectible")
        } else {
            ("void", "void")
        };
        let closed: SentInvoice = self
            .call(
                Method::POST,
                &format!("invoices/{id}/{verb}"),
                Some(&format!("{key}/{verb}")),
                &[],
            )
            .await?;
        if closed.id != id || closed.status != expected {
            return Err(provider_error("Stripe invoice does not match the request"));
        }
        Ok(())
    }

    async fn create_draft_for_customer(
        &self,
        batch: Uuid,
        request: &InvoiceRequest,
        customer: &str,
        due: &str,
    ) -> Result<InvoiceId, BillingError> {
        let mut extra = vec![
            ("description", request.reference.clone()),
            ("metadata[navigator_batch_id]", batch.to_string()),
        ];
        if request
            .line_items
            .iter()
            .any(|line| line.account_code == crate::ADVANCE_DEPOSIT_ACCOUNT_CODE)
        {
            extra.push(("metadata[navigator_advance]", "true".into()));
        }
        self.draft_with(
            batch,
            request,
            customer,
            due,
            &extra,
            PaymentMethods::AchOnly,
        )
        .await
    }

    async fn draft_with(
        &self,
        batch: Uuid,
        request: &InvoiceRequest,
        customer: &str,
        due: &str,
        extra: &[(&str, String)],
        methods: PaymentMethods,
    ) -> Result<InvoiceId, BillingError> {
        let mut fields = vec![
            ("customer", customer),
            ("auto_advance", "false"),
            ("collection_method", "send_invoice"),
            ("due_date", due),
            ("pending_invoice_items_behavior", "exclude"),
        ];
        fields.extend_from_slice(methods.fields());
        fields.extend(extra.iter().map(|(name, value)| (*name, value.as_str())));
        let discounted = extra.iter().any(|(name, _)| name.starts_with("discounts["));
        let invoice: StripeObject = self
            .call(
                Method::POST,
                "invoices",
                Some(&format!("{batch}/invoice")),
                &fields,
            )
            .await?;
        if invoice.livemode != self.live_mode() || !invoice.id.starts_with("in_") {
            return Err(provider_error("Stripe returned an invalid invoice"));
        }
        let mut total = 0i64;
        for (index, line) in request.line_items.iter().enumerate() {
            let amount = line
                .unit_amount_cents
                .checked_mul(i64::from(line.quantity))
                .ok_or_else(|| provider_error("invoice line amount overflow"))?;
            total = total
                .checked_add(amount)
                .ok_or_else(|| provider_error("invoice total overflow"))?;
            let amount = amount.to_string();
            let project_cost_id = line.project_cost_id.map(|id| id.to_string());
            let mut item = vec![
                ("customer", customer),
                ("invoice", invoice.id.as_str()),
                ("currency", "usd"),
                ("amount", amount.as_str()),
                ("description", line.description.as_str()),
            ];
            if let Some(id) = project_cost_id.as_deref() {
                item.push(("metadata[project_cost_id]", id));
            }
            let _: StripeObject = self
                .call(
                    Method::POST,
                    "invoiceitems",
                    Some(&format!("{batch}/item/{index}")),
                    &item,
                )
                .await?;
        }
        let draft: Invoice = self
            .call(Method::GET, &format!("invoices/{}", invoice.id), None, &[])
            .await?;
        if draft.livemode != self.live_mode()
            || draft.id != invoice.id
            || draft.status != "draft"
            || draft.auto_advance
            || draft.currency != "usd"
            || (if discounted {
                draft.subtotal
            } else {
                draft.total
            }) != total
        {
            return Err(provider_error(
                "Stripe draft does not match the reserved invoice",
            ));
        }
        Ok(InvoiceId(draft.id))
    }

    /// Find a completed draft after its create idempotency key may have expired.
    /// Search is eventually consistent, so a miss never permits a new create.
    pub async fn recover_draft(
        &self,
        batch: Uuid,
        request: &InvoiceRequest,
        customer: &str,
    ) -> Result<Option<InvoiceId>, BillingError> {
        #[derive(Deserialize)]
        struct RecoveryInvoice {
            #[serde(flatten)]
            invoice: Invoice,
            customer: String,
            due_date: Option<i64>,
            metadata: std::collections::HashMap<String, String>,
        }
        #[derive(Deserialize)]
        struct Matches {
            data: Vec<RecoveryInvoice>,
            has_more: bool,
        }
        #[derive(Deserialize)]
        struct StripeLine {
            amount: i64,
            description: String,
        }
        #[derive(Deserialize)]
        struct StripeLines {
            data: Vec<StripeLine>,
            has_more: bool,
        }
        if !stripe_identifier(customer, "cus_") {
            return Ok(None);
        }
        let query =
            format!(r#"metadata["navigator_batch_id"]:"{batch}" AND customer:"{customer}""#);
        let matches: Matches = self
            .call(Method::GET, "invoices/search", None, &[("query", &query)])
            .await?;
        let [recovered] = matches.data.as_slice() else {
            return Ok(None);
        };
        let due = request
            .due_date
            .and_then(|date| date.and_hms_opt(23, 59, 59))
            .map(|stamp| stamp.and_utc().timestamp());
        let draft = &recovered.invoice;
        if matches.has_more
            || recovered.customer != customer
            || recovered.due_date != due
            || recovered.metadata.get("navigator_batch_id") != Some(&batch.to_string())
            || (recovered
                .metadata
                .get("navigator_advance")
                .is_some_and(|value| value == "true")
                != request
                    .line_items
                    .iter()
                    .any(|line| line.account_code == crate::ADVANCE_DEPOSIT_ACCOUNT_CODE))
            || draft.livemode != self.live_mode()
            || draft.status != "draft"
            || draft.auto_advance
            || draft.currency != "usd"
            || !stripe_identifier(&draft.id, "in_")
        {
            return Ok(None);
        }
        let rows: StripeLines = self
            .call(
                Method::GET,
                &format!("invoices/{}/lines", draft.id),
                None,
                &[("limit", "100")],
            )
            .await?;
        let mut expected = request
            .line_items
            .iter()
            .map(|line| {
                (
                    i64::from(line.quantity).saturating_mul(line.unit_amount_cents),
                    line.description.as_str(),
                )
            })
            .collect::<Vec<_>>();
        expected.sort_unstable();
        let mut actual = rows
            .data
            .iter()
            .map(|row| (row.amount, row.description.as_str()))
            .collect::<Vec<_>>();
        actual.sort_unstable();
        Ok((!rows.has_more
            && actual == expected
            && expected
                .iter()
                .try_fold(0i64, |total, (amount, _)| total.checked_add(*amount))
                == Some(draft.total))
        .then(|| InvoiceId(draft.id.clone())))
    }

    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        key: Option<&str>,
        fields: &[(&str, &str)],
    ) -> Result<T, BillingError> {
        self.send(method, path, key, fields)
            .await?
            .json()
            .await
            .map_err(|_| provider_error("Stripe response invalid"))
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        key: Option<&str>,
        fields: &[(&str, &str)],
    ) -> Result<reqwest::Response, BillingError> {
        let url = self
            .base
            .join(path)
            .map_err(|_| provider_error("Stripe API path invalid"))?;
        let mut request = self
            .client
            .request(method, url)
            .bearer_auth(self.key)
            .header("Stripe-Version", "2026-10-28.endive");
        if let Some(account) = &self.connected_trust {
            request = request.header("Stripe-Account", account);
        }
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key).form(fields);
        } else if !fields.is_empty() {
            request = request.query(fields);
        }
        let response = request
            .send()
            .await
            .map_err(|_| provider_error("Stripe request failed"))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(BillingError::Missing);
        }
        response
            .error_for_status()
            .map_err(|_| provider_error("Stripe request failed"))
    }

    /// [`Self::call`], with Stripe's 404 for an object that no longer exists (a deleted draft) as `None`.
    async fn call_existing<T: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
    ) -> Result<Option<T>, BillingError> {
        match self.call(method, path, None, &[]).await {
            Err(BillingError::Missing) => Ok(None),
            found => found.map(Some),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InvoiceLine;
    use serde_json::json;
    use wiremock::{matchers, Mock, MockServer, ResponseTemplate};

    #[test]
    fn a_key_for_the_other_mode_cannot_create_invoices() {
        assert!(StripeInvoiceClient::new("", false).is_err());
        assert_eq!(
            api_base(false, Some("http://127.0.0.1:4010"))
                .unwrap()
                .as_str(),
            "http://127.0.0.1:4010/v1/"
        );
        assert_eq!(
            api_base(true, Some("http://127.0.0.1:4010"))
                .unwrap()
                .as_str(),
            "https://api.stripe.com/v1/"
        );
        assert!(api_base(false, Some("https://stripe.example/")).is_err());
        assert!(StripeInvoiceClient::new("sk_live_synthetic", false).is_err());
        assert!(StripeInvoiceClient::new("rk_test_synthetic", true).is_err());
    }

    #[test]
    fn an_http_client_that_cannot_be_built_is_reported_as_unavailable() {
        let unusable = Client::builder().user_agent("synthetic\nagent");
        let error = http_client(unusable).unwrap_err();
        assert!(
            error.to_string().contains("Stripe client unavailable"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn customer_refresh_refuses_foreign_deleted_and_unconfirmed_customers() {
        let server = MockServer::start().await;
        let mut client = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
        client.base = Url::parse(&format!("{}/v1/", server.uri())).unwrap();
        let person = Uuid::from_u128(7);
        let other = Uuid::from_u128(8);
        let customer = |id: &str, body: serde_json::Value| {
            Mock::given(matchers::method("GET"))
                .and(matchers::path(format!("/v1/customers/{id}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
        };
        customer("cus_Mismatch", json!({"id":"cus_Other","livemode":false}))
            .mount(&server)
            .await;
        customer("cus_Deleted", json!({"id":"cus_Deleted","deleted":true}))
            .mount(&server)
            .await;
        customer(
            "cus_Foreign",
            json!({"id":"cus_Foreign","livemode":false,"metadata":{"navigator_person_id":other.to_string()}}),
        )
        .mount(&server)
        .await;
        customer(
            "cus_Stale",
            json!({"id":"cus_Stale","livemode":false,"name":"Old"}),
        )
        .mount(&server)
        .await;
        Mock::given(matchers::method("POST"))
            .and(matchers::path("/v1/customers/cus_Stale"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id":"cus_Stale","livemode":false,"name":"Old"})),
            )
            .mount(&server)
            .await;
        Mock::given(matchers::method("POST"))
            .and(matchers::path("/v1/customers"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id":"bad","livemode":false})),
            )
            .mount(&server)
            .await;
        let identity = (person, "Fixture Person", "fixture@example.test");
        let message = |error: BillingError| error.to_string();
        for (id, expected) in [
            ("not-a-customer", "Stripe customer identity invalid"),
            ("cus_Mismatch", "Stripe customer identity mismatch"),
            ("cus_Deleted", "Stripe customer was deleted"),
            ("cus_Foreign", "Stripe customer belongs to another Person"),
            ("cus_Stale", "Stripe did not confirm the updated customer"),
        ] {
            let error = client.sync_customer(id, identity).await.unwrap_err();
            assert!(message(error).contains(expected), "{id}");
        }
        let error = client
            .ensure_customer(Some("cus_Deleted"), "create-key", identity)
            .await
            .unwrap_err();
        assert!(message(error).contains("Stripe returned an invalid customer"));
    }

    #[tokio::test]
    async fn expired_draft_recovery_reads_only_and_refuses_incomplete_lines() {
        let server = MockServer::start().await;
        let mut client = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
        client.base = Url::parse(&format!("{}/v1/", server.uri())).unwrap();
        Mock::given(matchers::method("GET")).and(matchers::path("/v1/invoices/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "has_more":false,"data":[{"id":"in_Example","livemode":false,"status":"draft","auto_advance":false,"currency":"usd","total":250,
                    "customer":"cus_Example","metadata":{"navigator_batch_id":Uuid::nil().to_string()}}]
            }))).expect(2).mount(&server).await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_Example/lines"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "has_more":false,"data":[{"amount":250,"description":"Reviewed work"}]
            })))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(matchers::method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let mut request = InvoiceRequest {
            contact_id: None,
            contact_name: "Example".into(),
            contact_email: "test@example.invalid".into(),
            reference: "example".into(),
            issued_date: None,
            due_date: None,
            line_items: vec![crate::InvoiceLine {
                description: "Reviewed work".into(),
                quantity: 1,
                unit_amount_cents: 250,
                account_code: "200".into(),
                project_cost_id: None,
                cost_source_reference: None,
            }],
        };
        assert_eq!(
            client
                .recover_draft(Uuid::nil(), &request, "cus_Example")
                .await
                .unwrap()
                .unwrap()
                .0,
            "in_Example"
        );
        request.line_items[0].description = "Different work".into();
        assert!(client
            .recover_draft(Uuid::nil(), &request, "cus_Example")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn a_person_has_one_managed_customer_in_each_of_two_state_accounts() {
        let server = MockServer::start().await;
        let person = Uuid::new_v4();
        for (account, customer) in [
            ("acct_StateOne", "cus_StateOne"),
            ("acct_StateTwo", "cus_StateTwo"),
        ] {
            Mock::given(matchers::method("POST"))
                .and(matchers::path("/v1/customers"))
                .and(matchers::header("Stripe-Account", account))
                .and(matchers::header(
                    "Idempotency-Key",
                    format!("{account}/{person}/customer"),
                ))
                .and(matchers::body_string_contains(format!(
                    "metadata%5Bnavigator_person_id%5D={person}"
                )))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"id":customer,"livemode":false})),
                )
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(matchers::method("GET"))
                .and(matchers::path(format!("/v1/customers/{customer}")))
                .and(matchers::header("Stripe-Account", account))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "id":customer,"livemode":false,"name":"Fixture Person","email":"old@example.test",
                    "metadata":{"navigator_person_id":person}
                })))
                .expect(2).mount(&server).await;
            Mock::given(matchers::method("POST"))
                .and(matchers::path(format!("/v1/customers/{customer}")))
                .and(matchers::header("Stripe-Account", account))
                .and(matchers::body_string_contains("email=new%40example.test"))
                .and(matchers::body_string_contains(format!("metadata%5Bnavigator_person_id%5D={person}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "id":customer,"livemode":false,"name":"Fixture Person","email":"new@example.test",
                    "metadata":{"navigator_person_id":person}
                })))
                .expect(1).mount(&server).await;

            let mut client = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
            client.base = Url::parse(&format!("{}/v1/", server.uri())).unwrap();
            client.connected_trust = Some(account.to_owned());
            let identity = (person, "Fixture Person", "old@example.test");
            let key = format!("{account}/{person}/customer");
            assert_eq!(
                client.ensure_customer(None, &key, identity).await.unwrap(),
                customer
            );
            assert_eq!(
                client
                    .ensure_customer(Some(customer), &key, identity)
                    .await
                    .unwrap(),
                customer
            );
            client
                .sync_customer(customer, (person, "Fixture Person", "new@example.test"))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn an_advance_draft_is_marked_carries_its_cost_and_must_read_back_as_reserved() {
        let cost = Uuid::now_v7();
        let request = InvoiceRequest {
            contact_id: None,
            contact_name: "Synthetic Client".into(),
            contact_email: "synthetic@example.test".into(),
            reference: "Matter synthetic".into(),
            line_items: vec![InvoiceLine {
                description: "Advance deposit".into(),
                quantity: 1,
                unit_amount_cents: 500,
                account_code: crate::ADVANCE_DEPOSIT_ACCOUNT_CODE.into(),
                project_cost_id: Some(cost),
                cost_source_reference: None,
            }],
            issued_date: None,
            due_date: chrono::NaiveDate::from_ymd_opt(2026, 11, 30),
        };
        for (invoice_id, refusal) in [
            ("ii_not_an_invoice", "invalid invoice"),
            ("in_synthetic", "does not match the reserved invoice"),
        ] {
            let server = MockServer::start().await;
            let mut client = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
            client.base = Url::parse(&format!("{}/v1/", server.uri())).unwrap();
            Mock::given(matchers::method("POST"))
                .and(matchers::path("/v1/invoices"))
                .and(matchers::body_string_contains("navigator_advance%5D=true"))
                .and(matchers::body_string_contains("=us_bank_account"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"id": invoice_id, "livemode": false})),
                )
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(matchers::method("POST"))
                .and(matchers::path("/v1/invoiceitems"))
                .and(matchers::body_string_contains(cost.to_string()))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"id": "ii_synthetic", "livemode": false})),
                )
                .mount(&server)
                .await;
            Mock::given(matchers::method("GET"))
                .and(matchers::path("/v1/invoices/in_synthetic"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "id": "in_synthetic", "livemode": false, "auto_advance": false,
                    "status": "draft", "currency": "usd", "total": 499
                })))
                .mount(&server)
                .await;
            let error = client
                .create_draft(Uuid::nil(), &request, "cus_synthetic")
                .await
                .unwrap_err();
            assert!(error.to_string().contains(refusal), "{error}");
        }
    }

    #[tokio::test]
    async fn a_trust_draft_keeps_all_items_in_the_reviewed_connected_account() {
        let server = MockServer::start().await;
        let account_read = Mock::given(matchers::method("GET")).and(matchers::path("/v1/account"));
        account_read
            .respond_with(|request: &wiremock::Request| {
                let account = if request.headers.get("Stripe-Account").is_some() {
                    "acct_Trust"
                } else {
                    "acct_Platform"
                };
                ResponseTemplate::new(200).set_body_json(json!({"id":account}))
            })
            .mount(&server)
            .await;
        let batch = Uuid::nil();
        let mut client = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
        client.base = Url::parse(&format!("{}/v1/", server.uri())).unwrap();
        let client = client.on_connected_trust("acct_Trust").await.unwrap();

        for (path, step, object_id) in [
            ("customers", "customer", "cus_synthetic"),
            ("invoices", "invoice", "in_synthetic"),
            ("invoiceitems", "item/0", "ii_synthetic"),
        ] {
            let mut mock = Mock::given(matchers::method("POST"))
                .and(matchers::header("Stripe-Account", "acct_Trust"))
                .and(matchers::path(format!("/v1/{path}")))
                .and(matchers::header(
                    "Authorization",
                    "Bearer sk_test_synthetic",
                ))
                .and(matchers::header(
                    "Idempotency-Key",
                    format!("{batch}/{step}"),
                ));
            if step == "invoice" {
                mock = mock.and(matchers::body_string_contains("auto_advance=false"));
            }
            if step == "item/0" {
                mock = mock
                    .and(matchers::body_string_contains("invoice=in_synthetic"))
                    .and(matchers::body_string_contains("amount=1234"));
            }
            mock.respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": object_id, "livemode": false
            })))
            .expect(1)
            .mount(&server)
            .await;
        }
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_synthetic"))
            .and(matchers::header("Stripe-Account", "acct_Trust"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "in_synthetic", "livemode": false, "auto_advance": false,
                "status": "draft", "currency": "usd", "total": 1234
            })))
            .expect(1)
            .mount(&server)
            .await;
        let customer = client
            .ensure_customer(
                None,
                &format!("{batch}/customer"),
                (batch, "Synthetic Client", "synthetic@example.test"),
            )
            .await
            .unwrap();
        let draft = client
            .create_draft(
                batch,
                &InvoiceRequest {
                    contact_id: None,
                    contact_name: "Synthetic Client".into(),
                    contact_email: "synthetic@example.test".into(),
                    reference: "Matter synthetic".into(),
                    line_items: vec![InvoiceLine {
                        description: "Synthetic work".into(),
                        quantity: 2,
                        unit_amount_cents: 617,
                        account_code: "200".into(),
                        project_cost_id: None,
                        cost_source_reference: None,
                    }],
                    issued_date: None,
                    due_date: chrono::NaiveDate::from_ymd_opt(2026, 11, 30),
                },
                &customer,
            )
            .await
            .unwrap();
        assert_eq!(draft.0, "in_synthetic");
    }
}

#[derive(Debug, Deserialize)]
pub struct CheckoutSession {
    pub id: String,
    pub livemode: bool,
    pub status: String,
    pub payment_status: String,
    pub client_reference_id: String,
    pub customer: Option<String>,
    pub subscription: Option<String>,
    pub url: Option<String>,
    pub consent: Option<CheckoutConsent>,
}

#[derive(Debug, Deserialize)]
pub struct CheckoutConsent {
    pub terms_of_service: Option<String>,
}

impl CheckoutSession {
    #[must_use]
    pub fn payment_url(&self) -> Option<&str> {
        self.url
            .as_deref()
            .filter(|url| trusted_stripe_url(url, "checkout.stripe.com"))
    }
}

#[derive(Debug, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub livemode: bool,
    pub customer: String,
    pub status: String,
    pub cancel_at_period_end: bool,
    pub items: SubscriptionItems,
}

#[derive(Debug, Deserialize)]
pub struct SubscriptionItems {
    pub data: Vec<SubscriptionItem>,
}

#[derive(Debug, Deserialize)]
pub struct SubscriptionItem {
    pub current_period_end: i64,
    pub price: SubscriptionPrice,
}

#[derive(Debug, Deserialize)]
pub struct SubscriptionPrice {
    pub unit_amount: Option<i64>,
    pub currency: String,
    pub recurring: SubscriptionInterval,
}

#[derive(Debug, Deserialize)]
pub struct SubscriptionInterval {
    pub interval: String,
    pub interval_count: u32,
}

impl StripeInvoiceClient<'_> {
    pub async fn checkout_session(&self, id: &str) -> Result<CheckoutSession, BillingError> {
        if !stripe_identifier(id, "cs_") {
            return Err(provider_error("invalid checkout identity"));
        }
        let session: CheckoutSession = self
            .call(Method::GET, &format!("checkout/sessions/{id}"), None, &[])
            .await?;
        if session.id != id || session.livemode != self.live_mode() {
            return Err(provider_error("checkout identity mismatch"));
        }
        Ok(session)
    }

    pub async fn subscription(&self, id: &str) -> Result<Subscription, BillingError> {
        if !stripe_identifier(id, "sub_") {
            return Err(provider_error("invalid subscription identity"));
        }
        let subscription: Subscription = self
            .call(Method::GET, &format!("subscriptions/{id}"), None, &[])
            .await?;
        self.check_subscription(id, subscription)
    }

    fn live_mode(&self) -> bool {
        self.key.starts_with("sk_live_") || self.key.starts_with("rk_live_")
    }

    fn check_subscription(
        &self,
        id: &str,
        subscription: Subscription,
    ) -> Result<Subscription, BillingError> {
        if subscription.id != id
            || subscription.livemode != self.live_mode()
            || !stripe_identifier(&subscription.customer, "cus_")
        {
            return Err(provider_error("subscription identity mismatch"));
        }
        Ok(subscription)
    }
}

/// Who a one-off invoice bills: a Customer Stripe already holds, or a new
/// one created under the invoice's idempotency key.
pub enum InvoiceCustomer<'a> {
    Existing(&'a str),
    New { name: &'a str, email: &'a str },
}

/// A one-off invoice the payer owes outright: a month's Legal Sandbox overage.
pub struct OneOffInvoice<'a> {
    /// The stable key every write uses, so a retry finds the same objects.
    pub key: Uuid,
    pub customer: InvoiceCustomer<'a>,
    pub description: &'a str,
    pub amount_cents: i64,
    pub days_until_due: u32,
    /// `metadata[<name>]` naming the Navigator record the invoice answers for.
    pub metadata: (&'a str, String),
}

/// A finalized, sent invoice and what Stripe reports about its payment.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SentInvoice {
    pub id: String,
    pub livemode: bool,
    pub status: String,
    pub currency: String,
    pub total: i64,
    #[serde(default)]
    pub amount_paid: i64,
    #[serde(default)]
    pub hosted_invoice_url: Option<String>,
    #[serde(default)]
    pub number: Option<String>,
    #[serde(default)]
    pub invoice_pdf: Option<String>,
}

/// A PDF reference from a finalized Stripe Invoice.
pub struct FinalizedInvoicePdf<'a> {
    number: &'a str,
    url: Url,
}

impl FinalizedInvoicePdf<'_> {
    #[must_use]
    pub const fn number(&self) -> &str {
        self.number
    }
}

#[derive(Deserialize)]
pub struct InvoicePayment {
    pub id: String,
    /// Null on Stripe until the payment is credited; read as zero.
    #[serde(deserialize_with = "null_as_zero")]
    pub amount_paid: i64,
    pub status_transitions: PaymentTransitions,
    pub payment: PaymentReference,
    invoice: String,
    livemode: bool,
    currency: String,
    status: String,
}

#[derive(Deserialize)]
pub struct PaymentTransitions {
    #[serde(deserialize_with = "null_as_zero")]
    pub paid_at: i64,
}

fn null_as_zero<'de, D: serde::Deserializer<'de>>(value: D) -> Result<i64, D::Error> {
    Option::<i64>::deserialize(value).map(Option::unwrap_or_default)
}

#[derive(Deserialize)]
pub struct PaymentReference {
    pub payment_intent: Option<String>,
    pub charge: Option<String>,
}

/// A charge on a Navigator invoice, with any dispute Stripe holds on it.
#[derive(Debug, Deserialize)]
pub struct InvoiceCharge {
    pub id: String,
    /// The sum Stripe has refunded against the charge so far.
    #[serde(default)]
    pub amount_refunded: i64,
    #[serde(default)]
    pub amount: i64,
    #[serde(default)]
    pub created: i64,
    /// `pending` while a bank debit clears, then `succeeded` or `failed`.
    #[serde(default)]
    pub status: String,
    payment_intent: Option<String>,
    livemode: bool,
    /// Present only when expanded; [`StripeInvoiceClient::invoice_charges`]
    /// always expands it.
    #[serde(default)]
    pub dispute: Option<ChargeDispute>,
}

/// A chargeback or returned ACH debit Stripe holds or has resolved against
/// a charge.
#[derive(Debug, Deserialize)]
pub struct ChargeDispute {
    pub id: String,
    /// The amount in dispute, positive.
    pub amount: i64,
    pub created: i64,
    /// `needs_response`, `under_review`, `warning_under_review`, `won`,
    /// `lost`, `warning_closed`, per Stripe's dispute lifecycle.
    pub status: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub balance_transactions: Vec<ChargeRefundFee>,
}

impl ChargeDispute {
    /// Whether the payer's bank has taken the money back for good. A
    /// returned ACH debit starts here, with no contested stage.
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.status == "lost"
    }

    /// Whether the invoice cannot be read as paid: its money is contested
    /// or already gone.
    #[must_use]
    pub fn holds_invoice(&self) -> bool {
        self.is_lost()
            || matches!(
                self.status.as_str(),
                "needs_response" | "under_review" | "warning_under_review"
            )
    }
}

/// A refund Stripe returned against a charge, its balance transaction
/// expanded so the fee it carries is read at cost.
#[derive(Debug, Deserialize)]
pub struct ChargeRefund {
    pub id: String,
    /// The amount returned to the payer, positive.
    pub amount: i64,
    pub created: i64,
    /// `succeeded` once the money has actually moved.
    pub status: String,
    charge: String,
    livemode: bool,
    #[serde(default)]
    pub balance_transaction: Option<ChargeRefundFee>,
    /// Why the refund was issued (`requested_by_customer`, `duplicate`,
    /// `fraudulent`, …), when Stripe reports one.
    #[serde(default)]
    pub reason: Option<String>,
}

/// The fee side of a refund's balance transaction. Stripe does not return
/// a payment's processing fee on refund, so this is usually zero; a
/// dispute-withdrawal transaction carries the dispute fee.
#[derive(Debug, Deserialize)]
pub struct ChargeRefundFee {
    pub fee: i64,
}

impl SentInvoice {
    /// The provider's invoice document and invoice number.
    #[must_use]
    pub fn finalized_pdf(&self) -> Option<FinalizedInvoicePdf<'_>> {
        if !matches!(
            self.status.as_str(),
            "open" | "paid" | "void" | "uncollectible"
        ) {
            return None;
        }
        let number = self
            .number
            .as_deref()
            .filter(|number| !number.trim().is_empty())?;
        let raw = self.invoice_pdf.as_deref()?;
        let url = Url::parse(raw).ok()?;
        (trusted_stripe_url(raw, "pay.stripe.com")
            && url.port().is_none()
            && url.path().starts_with("/invoice/")
            && url.path().ends_with("/pdf"))
        .then_some(FinalizedInvoicePdf { number, url })
    }

    /// Paid in full in USD: the only state that turns a Purchase on.
    #[must_use]
    pub fn paid(&self, amount_cents: i64) -> bool {
        self.status == "paid"
            && self.currency == "usd"
            && self.total == amount_cents
            && self.amount_paid == amount_cents
    }
}

impl StripeInvoiceClient<'_> {
    /// Create, finalize, and send one invoice. The hosted invoice page is the
    /// payer's pay link. Every write carries `key`, so a retry within Stripe's
    /// idempotency window converges on the same invoice.
    pub async fn send_one_off_invoice(
        &self,
        invoice: &OneOffInvoice<'_>,
    ) -> Result<SentInvoice, BillingError> {
        if invoice.amount_cents <= 0 || invoice.description.trim().is_empty() {
            return Err(provider_error("invoice amount or description missing"));
        }
        let key = invoice.key;
        let customer = match invoice.customer {
            InvoiceCustomer::Existing(id) => {
                if !stripe_identifier(id, "cus_") {
                    return Err(provider_error("invalid customer identity"));
                }
                id.to_owned()
            }
            InvoiceCustomer::New { name, email } => {
                let customer: StripeObject = self
                    .call(
                        Method::POST,
                        "customers",
                        Some(&format!("{key}/customer")),
                        &[("name", name), ("email", email)],
                    )
                    .await?;
                if customer.livemode != self.live_mode() || !stripe_identifier(&customer.id, "cus_")
                {
                    return Err(provider_error("Stripe returned an invalid customer"));
                }
                customer.id
            }
        };
        let (metadata_name, metadata_value) = &invoice.metadata;
        let metadata_field = format!("metadata[{metadata_name}]");
        let days = invoice.days_until_due.to_string();
        let draft: StripeObject = self
            .call(
                Method::POST,
                "invoices",
                Some(&format!("{key}/invoice")),
                &[
                    ("customer", &customer),
                    ("auto_advance", "false"),
                    ("collection_method", "send_invoice"),
                    ("days_until_due", &days),
                    ("description", invoice.description),
                    ("pending_invoice_items_behavior", "exclude"),
                    (&metadata_field, metadata_value),
                ],
            )
            .await?;
        if draft.livemode != self.live_mode() || !stripe_identifier(&draft.id, "in_") {
            return Err(provider_error("Stripe returned an invalid invoice"));
        }
        let amount = invoice.amount_cents.to_string();
        let _: StripeObject = self
            .call(
                Method::POST,
                "invoiceitems",
                Some(&format!("{key}/item/0")),
                &[
                    ("customer", &customer),
                    ("invoice", &draft.id),
                    ("currency", "usd"),
                    ("amount", &amount),
                    ("description", invoice.description),
                ],
            )
            .await?;
        let _: SentInvoice = self
            .call(
                Method::POST,
                &format!("invoices/{}/finalize", draft.id),
                Some(&format!("{key}/finalize")),
                &[("auto_advance", "false")],
            )
            .await?;
        let sent: SentInvoice = self
            .call(
                Method::POST,
                &format!("invoices/{}/send", draft.id),
                Some(&format!("{key}/send")),
                &[],
            )
            .await?;
        self.check_sent(&draft.id, invoice.amount_cents, sent)
    }

    /// Read the provider state even when the invoice has yet to be finalized.
    pub async fn invoice_snapshot(&self, id: &str) -> Result<SentInvoice, BillingError> {
        if !stripe_identifier(id, "in_") {
            return Err(provider_error("invalid invoice identity"));
        }
        let invoice: SentInvoice = self
            .call(Method::GET, &format!("invoices/{id}"), None, &[])
            .await?;
        if invoice.id != id || invoice.livemode != self.live_mode() || invoice.currency != "usd" {
            return Err(provider_error("Stripe invoice snapshot does not match"));
        }
        Ok(invoice)
    }

    /// The invoice as Stripe holds it now, or `None` when Stripe no longer has it (a draft deleted there).
    pub async fn invoice_if_exists(&self, id: &str) -> Result<Option<SentInvoice>, BillingError> {
        if !stripe_identifier(id, "in_") {
            return Err(provider_error("invalid invoice identity"));
        }
        let Some(invoice) = self
            .call_existing::<SentInvoice>(Method::GET, &format!("invoices/{id}"))
            .await?
        else {
            return Ok(None);
        };
        if invoice.id != id || invoice.livemode != self.live_mode() || invoice.currency != "usd" {
            return Err(provider_error("Stripe invoice snapshot does not match"));
        }
        Ok(Some(invoice))
    }

    /// Delete a draft that was never finalized. A draft Stripe no longer has is already deleted.
    pub async fn delete_draft(&self, id: &str) -> Result<(), BillingError> {
        #[derive(Deserialize)]
        struct Deleted {
            id: String,
            deleted: bool,
        }
        if !stripe_identifier(id, "in_") {
            return Err(provider_error("invalid invoice identity"));
        }
        match self
            .call_existing::<Deleted>(Method::DELETE, &format!("invoices/{id}"))
            .await?
        {
            Some(deleted) if deleted.id != id || !deleted.deleted => {
                Err(provider_error("Stripe did not delete the draft"))
            }
            _ => Ok(()),
        }
    }

    /// Change an unsent draft in place: its due date, memo, and lines. Lines are replaced whole after reading the
    /// lines the draft holds, so repeating an edit that stopped partway converges on the requested lines. Nothing
    /// is sent.
    pub async fn update_draft(&self, id: &str, edit: &DraftEdit<'_>) -> Result<(), BillingError> {
        #[derive(Deserialize)]
        struct Lines {
            data: Vec<StripeObject>,
            has_more: bool,
        }
        if !stripe_identifier(id, "in_") {
            return Err(provider_error("invalid invoice identity"));
        }
        let key = || Uuid::now_v7().to_string();
        let due = edit.due_date.map(|day| {
            (day.and_time(chrono::NaiveTime::MIN).and_utc().timestamp() + 86_399).to_string()
        });
        let mut fields = Vec::new();
        if let Some(due) = &due {
            fields.push(("due_date", due.as_str()));
        }
        if let Some(memo) = edit.memo {
            fields.push(("description", memo));
        }
        if !fields.is_empty() {
            let _: StripeObject = self
                .call(
                    Method::POST,
                    &format!("invoices/{id}"),
                    Some(&key()),
                    &fields,
                )
                .await?;
        }
        let mut expected = None;
        if let Some(lines) = edit.lines {
            let current: Lines = self
                .call(
                    Method::GET,
                    &format!("invoices/{id}/lines"),
                    None,
                    &[("limit", "100")],
                )
                .await?;
            if current.has_more {
                return Err(provider_error("Stripe draft has too many lines to replace"));
            }
            let mut removed = Vec::new();
            for (index, line) in current.data.iter().enumerate() {
                removed.push((format!("lines[{index}][id]"), line.id.clone()));
                removed.push((format!("lines[{index}][behavior]"), "delete".to_owned()));
            }
            let mut added = Vec::new();
            let mut total = 0i64;
            for (index, line) in lines.iter().enumerate() {
                let amount = line
                    .unit_amount_cents
                    .saturating_mul(i64::from(line.quantity));
                total = total.saturating_add(amount);
                added.push((format!("lines[{index}][amount]"), amount.to_string()));
                added.push((
                    format!("lines[{index}][description]"),
                    line.description.clone(),
                ));
            }
            for (verb, form) in [("remove_lines", &removed), ("add_lines", &added)] {
                if form.is_empty() {
                    continue;
                }
                let form: Vec<(&str, &str)> = form
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .collect();
                let _: StripeObject = self
                    .call(
                        Method::POST,
                        &format!("invoices/{id}/{verb}"),
                        Some(&key()),
                        &form,
                    )
                    .await?;
            }
            expected = Some(total);
        }
        let draft: Invoice = self
            .call(Method::GET, &format!("invoices/{id}"), None, &[])
            .await?;
        let lines_total = if edit.discounted {
            draft.subtotal
        } else {
            draft.total
        };
        if draft.id != id
            || draft.livemode != self.live_mode()
            || draft.status != "draft"
            || expected.is_some_and(|total| total != lines_total)
        {
            return Err(provider_error("Stripe draft does not match the edit"));
        }
        Ok(())
    }

    /// Email an invoice already finalized (in Stripe, or by an earlier attempt that stopped before sending) under
    /// the same `{key}/send` a full send uses, so a retry never sends twice.
    pub async fn send_finalized(&self, key: Uuid, id: &str) -> Result<SentInvoice, BillingError> {
        if !stripe_identifier(id, "in_") {
            return Err(provider_error("invalid invoice identity"));
        }
        let sent: SentInvoice = self
            .call(
                Method::POST,
                &format!("invoices/{id}/send"),
                Some(&format!("{key}/send")),
                &[],
            )
            .await?;
        if sent.id != id || sent.livemode != self.live_mode() || sent.status == "draft" {
            return Err(provider_error("Stripe invoice does not match the request"));
        }
        Ok(sent)
    }

    /// Check this account's retained events for an email send of this invoice.
    pub async fn invoice_was_sent(
        &self,
        account: &str,
        invoice: &str,
        since: i64,
    ) -> Result<bool, BillingError> {
        #[derive(Deserialize)]
        struct Page {
            data: Vec<Event>,
            has_more: bool,
        }

        #[derive(Deserialize)]
        struct Event {
            id: String,
            account: Option<String>,
            livemode: bool,
            #[serde(rename = "type")]
            kind: String,
            data: EventData,
        }

        #[derive(Deserialize)]
        struct EventData {
            object: StripeObject,
        }

        let since = since.to_string();
        let mut cursor = None::<String>;
        loop {
            let mut query = vec![
                ("type", "invoice.sent"),
                ("created[gte]", since.as_str()),
                ("limit", "100"),
            ];
            if let Some(cursor) = cursor.as_deref() {
                query.push(("starting_after", cursor));
            }
            let page: Page = self.call(Method::GET, "events", None, &query).await?;
            if page.data.iter().any(|event| {
                event.kind == "invoice.sent"
                    && event.livemode == self.live_mode()
                    && event.data.object.livemode == self.live_mode()
                    && event.account.as_deref().is_none_or(|id| id == account)
                    && event.data.object.id == invoice
            }) {
                return Ok(true);
            }
            if !page.has_more {
                return Ok(false);
            }
            let next = page.data.last().map(|event| event.id.clone());
            if next.is_none() || next == cursor {
                return Err(provider_error("Stripe event pagination did not advance"));
            }
            cursor = next;
        }
    }

    /// Read the PDF from Stripe without the invoice API's authentication.
    pub async fn download_invoice_pdf(
        &self,
        pdf: &FinalizedInvoicePdf<'_>,
    ) -> Result<Vec<u8>, BillingError> {
        const MAX_PDF_BYTES: usize = 20 * 1024 * 1024;
        let failure = || provider_error("Stripe invoice PDF unavailable");
        let mut response = self
            .client
            .get(pdf.url.clone())
            .send()
            .await
            .map_err(|_| failure())?;
        if !response.status().is_success() {
            return Err(failure());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
            if bytes.len() + chunk.len() > MAX_PDF_BYTES {
                return Err(failure());
            }
            bytes.extend_from_slice(&chunk);
        }
        if !bytes.starts_with(b"%PDF-") {
            return Err(failure());
        }
        Ok(bytes)
    }

    /// Paid Stripe allocations.
    pub async fn invoice_payments(&self, id: &str) -> Result<Vec<InvoicePayment>, BillingError> {
        self.payment_pages(id, Some("paid")).await
    }

    /// Stripe allocations, credited or not, paginated by Invoice Payment identity.
    async fn payment_pages(
        &self,
        id: &str,
        status: Option<&str>,
    ) -> Result<Vec<InvoicePayment>, BillingError> {
        #[derive(Deserialize)]
        struct Page {
            data: Vec<InvoicePayment>,
            has_more: bool,
        }
        if !stripe_identifier(id, "in_") {
            return Err(provider_error("invalid invoice identity"));
        }
        let mut out = Vec::new();
        let mut cursor = None::<String>;
        loop {
            let mut query = vec![("invoice", id), ("limit", "100")];
            query.extend(status.map(|status| ("status", status)));
            if let Some(cursor) = cursor.as_deref() {
                query.push(("starting_after", cursor));
            }
            let page: Page = self
                .call(Method::GET, "invoice_payments", None, &query)
                .await?;
            if page.data.iter().any(|p| {
                p.invoice != id
                    || p.livemode != self.live_mode()
                    || p.currency != "usd"
                    || status.is_some_and(|status| p.status != status)
                    || (p.status == "paid" && p.status_transitions.paid_at == 0)
                    || !stripe_identifier(&p.id, "inpay_")
            }) {
                return Err(provider_error("Stripe payment does not match its invoice"));
            }
            if !page.has_more {
                out.extend(page.data);
                return Ok(out);
            }
            let next = page.data.last().map(|p| p.id.clone());
            if next.is_none() || next == cursor {
                return Err(provider_error("Stripe payment pagination did not advance"));
            }
            cursor = next;
            out.extend(page.data);
        }
    }

    /// Read one invoice back, for its payment status.
    pub async fn invoice_state(
        &self,
        id: &str,
        amount_cents: i64,
    ) -> Result<SentInvoice, BillingError> {
        if !stripe_identifier(id, "in_") {
            return Err(provider_error("invalid invoice identity"));
        }
        let invoice: SentInvoice = self
            .call(Method::GET, &format!("invoices/{id}"), None, &[])
            .await?;
        self.check_sent(id, amount_cents, invoice)
    }

    /// Every charge attempted for the invoice, including a bank debit still
    /// clearing and one that failed, disputes expanded, so
    /// refunds and chargebacks read back under the same snapshot discipline
    /// the invoice status does (ENG-1441). A Stripe charge names its payment
    /// intent and not its invoice, so the invoice's payments lead to it.
    pub async fn invoice_charges(&self, id: &str) -> Result<Vec<InvoiceCharge>, BillingError> {
        let mut out = Vec::new();
        for payment in self.payment_pages(id, None).await? {
            if let Some(intent) = payment.payment.payment_intent {
                out.extend(self.payment_charges(&intent).await?);
            }
        }
        Ok(out)
    }

    async fn payment_charges(&self, intent: &str) -> Result<Vec<InvoiceCharge>, BillingError> {
        #[derive(Deserialize)]
        struct Page {
            data: Vec<InvoiceCharge>,
            has_more: bool,
        }
        if !stripe_identifier(intent, "pi_") {
            return Err(provider_error("invalid payment identity"));
        }
        let mut out = Vec::new();
        let mut cursor = None::<String>;
        loop {
            let mut query = vec![
                ("payment_intent", intent),
                ("limit", "100"),
                ("expand[]", "data.dispute"),
            ];
            if let Some(cursor) = cursor.as_deref() {
                query.push(("starting_after", cursor));
            }
            let page: Page = self.call(Method::GET, "charges", None, &query).await?;
            if page.data.iter().any(|charge| {
                charge.payment_intent.as_deref() != Some(intent)
                    || charge.livemode != self.live_mode()
                    || !charge_identifier(&charge.id)
            }) {
                return Err(provider_error("Stripe charge does not match its payment"));
            }
            if !page.has_more {
                out.extend(page.data);
                return Ok(out);
            }
            let next = page.data.last().map(|charge| charge.id.clone());
            if next.is_none() || next == cursor {
                return Err(provider_error("Stripe charge pagination did not advance"));
            }
            cursor = next;
            out.extend(page.data);
        }
    }

    /// The refunds Stripe holds on one charge, its fee-bearing balance
    /// transaction expanded (the [`top_up`] fee-readback precedent).
    pub async fn charge_refunds(&self, charge: &str) -> Result<Vec<ChargeRefund>, BillingError> {
        #[derive(Deserialize)]
        struct Page {
            data: Vec<ChargeRefund>,
            has_more: bool,
        }
        if !charge_identifier(charge) {
            return Err(provider_error("invalid charge identity"));
        }
        let mut out = Vec::new();
        let mut cursor = None::<String>;
        loop {
            let mut query = vec![
                ("charge", charge),
                ("limit", "100"),
                ("expand[]", "data.balance_transaction"),
            ];
            if let Some(cursor) = cursor.as_deref() {
                query.push(("starting_after", cursor));
            }
            let page: Page = self.call(Method::GET, "refunds", None, &query).await?;
            if page.data.iter().any(|refund| {
                refund.charge != charge
                    || refund.livemode != self.live_mode()
                    || !(stripe_identifier(&refund.id, "re_")
                        || stripe_identifier(&refund.id, "pyr_"))
            }) {
                return Err(provider_error("Stripe refund does not match its charge"));
            }
            if !page.has_more {
                out.extend(page.data);
                return Ok(out);
            }
            let next = page.data.last().map(|refund| refund.id.clone());
            if next.is_none() || next == cursor {
                return Err(provider_error("Stripe refund pagination did not advance"));
            }
            cursor = next;
            out.extend(page.data);
        }
    }

    fn check_sent(
        &self,
        id: &str,
        amount_cents: i64,
        invoice: SentInvoice,
    ) -> Result<SentInvoice, BillingError> {
        if invoice.id != id
            || invoice.livemode != self.live_mode()
            || invoice.currency != "usd"
            || invoice.total != amount_cents
            || invoice.status == "draft"
            || invoice
                .hosted_invoice_url
                .as_deref()
                .is_some_and(|url| !trusted_stripe_url(url, "invoice.stripe.com"))
        {
            return Err(provider_error("Stripe invoice does not match the request"));
        }
        Ok(invoice)
    }
}

/// A card charge is `ch_`; an ACH debit is `py_`, and its refund `pyr_`.
fn charge_identifier(value: &str) -> bool {
    stripe_identifier(value, "ch_") || stripe_identifier(value, "py_")
}

fn stripe_identifier(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix)
        && value.len() > prefix.len()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn trusted_stripe_url(value: &str, host: &str) -> bool {
    Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some(host)
            && url.username().is_empty()
            && url.password().is_none()
    })
}

#[cfg(test)]
mod subscription_tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    fn session(purchase: Uuid) -> serde_json::Value {
        json!({"id":"cs_test_checkout", "livemode":false, "status":"open", "payment_status":"unpaid",
            "client_reference_id":purchase.to_string(), "customer":null, "subscription":null,
            "url":"https://checkout.stripe.com/c/pay/cs_test_checkout"})
    }

    fn subscription() -> serde_json::Value {
        json!({"id":"sub_synthetic", "livemode":false, "customer":"cus_synthetic", "status":"active",
            "cancel_at_period_end":true, "items":{"data":[{"current_period_end":1_900_000_000,
            "price":{"unit_amount":2900, "currency":"usd", "recurring":{"interval":"month","interval_count":1}}}]}})
    }

    #[tokio::test]
    async fn provider_identifiers_cannot_escape_the_subscription_path() {
        let stripe = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
        assert!(stripe.subscription("sub_../customers").await.is_err());
        assert!(stripe
            .checkout_session("cs_?expand=customer")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn checkout_and_subscription_reads_accept_only_the_requested_object_in_this_mode() {
        let server = MockServer::start().await;
        let purchase = Uuid::now_v7();
        let mut foreign_session = session(purchase);
        foreign_session["id"] = json!("cs_test_other");
        let mut live_subscription = subscription();
        live_subscription["livemode"] = json!(true);
        for (route, body) in [
            ("/v1/checkout/sessions/cs_test_checkout", session(purchase)),
            ("/v1/checkout/sessions/cs_test_swapped", foreign_session),
            ("/v1/subscriptions/sub_synthetic", subscription()),
            ("/v1/subscriptions/sub_live", live_subscription),
        ] {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
        let mut stripe = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
        stripe.base = Url::parse(&format!("{}/v1/", server.uri())).unwrap();
        let checkout = stripe.checkout_session("cs_test_checkout").await.unwrap();
        assert_eq!(checkout.client_reference_id, purchase.to_string());
        assert!(stripe.checkout_session("cs_test_swapped").await.is_err());
        let renewal = stripe.subscription("sub_synthetic").await.unwrap();
        assert_eq!(renewal.customer, "cus_synthetic");
        assert!(stripe.subscription("sub_live").await.is_err());
    }
}

#[cfg(test)]
#[path = "stripe_sandbox.rs"]
mod sandbox;

#[cfg(test)]
mod one_off_tests {
    use super::*;
    use serde_json::json;
    use wiremock::{matchers, Mock, MockServer, ResponseTemplate};

    fn sent(status: &str, paid: i64) -> serde_json::Value {
        json!({"id":"in_synthetic", "livemode":false, "status":status, "currency":"usd",
            "total":10000, "amount_paid":paid,
            "hosted_invoice_url":"https://invoice.stripe.com/i/synthetic"})
    }

    fn client(server: &MockServer) -> StripeInvoiceClient<'static> {
        let mut client = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
        client.base = Url::parse(&format!("{}/v1/", server.uri())).unwrap();
        client
    }

    #[tokio::test]
    async fn send_history_matches_invoice_account_and_mode_across_pages() {
        let server = MockServer::start().await;
        let event = |id: &str, kind: &str, account: &str, live: bool, invoice: &str| {
            json!({
                "id": id, "type": kind, "account": account, "livemode": live,
                "data": { "object": { "id": invoice, "livemode": live } }
            })
        };
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/events"))
            .and(matchers::query_param("type", "invoice.sent"))
            .and(matchers::query_param("created[gte]", "1700000000"))
            .and(matchers::header("stripe-account", "acct_trust"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "has_more": true,
                "data": [
                    event("evt_wrong_account", "invoice.sent", "acct_other", false, "in_synthetic"),
                    event("evt_finalized", "invoice.finalized", "acct_trust", false, "in_synthetic"),
                    event("evt_wrong_mode", "invoice.sent", "acct_trust", true, "in_synthetic"),
                    event("evt_cursor", "invoice.sent", "acct_trust", false, "in_other")
                ]
            })))
            .with_priority(2)
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/events"))
            .and(matchers::query_param("starting_after", "evt_cursor"))
            .and(matchers::header("stripe-account", "acct_trust"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "has_more": false,
                "data": [event("evt_sent", "invoice.sent", "acct_trust", false, "in_sent")]
            })))
            .with_priority(1)
            .expect(2)
            .mount(&server)
            .await;
        let mut direct_event = event(
            "evt_direct",
            "invoice.sent",
            "acct_operating",
            false,
            "in_direct",
        );
        direct_event["account"] = serde_json::Value::Null;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "has_more": false, "data": [direct_event]
            })))
            .with_priority(3)
            .expect(1)
            .mount(&server)
            .await;
        assert!(client(&server)
            .invoice_was_sent("acct_operating", "in_direct", 1_700_000_000)
            .await
            .unwrap());
        let mut stripe = client(&server);
        stripe.connected_trust = Some("acct_trust".into());
        assert!(!stripe
            .invoice_was_sent("acct_trust", "in_synthetic", 1_700_000_000)
            .await
            .unwrap());
        assert!(stripe
            .invoice_was_sent("acct_trust", "in_sent", 1_700_000_000)
            .await
            .unwrap());
    }

    #[test]
    fn invoice_pdf_uses_the_finalized_invoice_url_and_number() {
        let mut body = sent("open", 0);
        body["number"] = json!("INV-42");
        body["invoice_pdf"] = json!("https://pay.stripe.com/invoice/synthetic/pdf?s=ap");
        let invoice: SentInvoice = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(invoice.finalized_pdf().unwrap().number(), "INV-42");

        for (field, value) in [
            ("status", json!("draft")),
            ("number", serde_json::Value::Null),
            ("invoice_pdf", serde_json::Value::Null),
            (
                "invoice_pdf",
                json!("https://pay.stripe.com.example.com/invoice/synthetic/pdf"),
            ),
            (
                "invoice_pdf",
                json!("https://pay.stripe.com/invoice/synthetic/receipt"),
            ),
        ] {
            let mut invalid = body.clone();
            invalid[field] = value;
            let invoice: SentInvoice = serde_json::from_value(invalid).unwrap();
            assert!(invoice.finalized_pdf().is_none(), "{field}");
        }
    }

    #[tokio::test]
    async fn invoice_pdf_bytes_are_fetched_without_the_stripe_api_key() {
        let server = MockServer::start().await;
        let bytes = b"%PDF-1.7\nSynthetic invoice";
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/invoice/synthetic/pdf"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        let pdf = FinalizedInvoicePdf {
            number: "INV-42",
            url: Url::parse(&format!("{}/invoice/synthetic/pdf", server.uri())).unwrap(),
        };

        assert_eq!(
            client(&server).download_invoice_pdf(&pdf).await.unwrap(),
            bytes
        );
        let requests = server.received_requests().await.unwrap();
        assert!(!requests[0].headers.contains_key("authorization"));
        assert!(!requests[0].headers.contains_key("stripe-account"));
    }

    #[tokio::test]
    async fn a_one_off_invoice_is_created_finalized_and_sent_under_one_stable_key() {
        let server = MockServer::start().await;
        let key = Uuid::nil();
        for (route, step, body) in [
            (
                "/v1/customers",
                "customer",
                json!({"id":"cus_synthetic","livemode":false}),
            ),
            (
                "/v1/invoices",
                "invoice",
                json!({"id":"in_synthetic","livemode":false}),
            ),
            (
                "/v1/invoiceitems",
                "item/0",
                json!({"id":"ii_synthetic","livemode":false}),
            ),
            (
                "/v1/invoices/in_synthetic/finalize",
                "finalize",
                sent("open", 0),
            ),
            ("/v1/invoices/in_synthetic/send", "send", sent("open", 0)),
        ] {
            let mut mock = Mock::given(matchers::method("POST"))
                .and(matchers::path(route))
                .and(matchers::header("Idempotency-Key", format!("{key}/{step}")));
            if step == "invoice" {
                mock = mock
                    .and(matchers::body_string_contains(
                        "collection_method=send_invoice",
                    ))
                    .and(matchers::body_string_contains("days_until_due=14"))
                    .and(matchers::body_string_contains("navigator_purchase_id"));
            }
            if step == "item/0" {
                mock = mock.and(matchers::body_string_contains("amount=10000"));
            }
            mock.respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
        }
        let invoice = client(&server)
            .send_one_off_invoice(&OneOffInvoice {
                key,
                customer: InvoiceCustomer::New {
                    name: "Synthetic Client",
                    email: "client@example.com",
                },
                description: "Consultation",
                amount_cents: 10_000,
                days_until_due: 14,
                metadata: ("navigator_purchase_id", key.to_string()),
            })
            .await
            .unwrap();
        assert_eq!(
            invoice.hosted_invoice_url.as_deref(),
            Some("https://invoice.stripe.com/i/synthetic")
        );
        assert!(!invoice.paid(10_000));
    }

    /// A customer or draft Stripe returns in the other mode is refused
    /// before any line item is attached.
    #[tokio::test]
    async fn a_one_off_invoice_refuses_objects_from_the_other_mode() {
        let server = MockServer::start().await;
        for route in ["/v1/customers", "/v1/invoices"] {
            Mock::given(matchers::method("POST"))
                .and(matchers::path(route))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"id": "in_live", "livemode": true})),
                )
                .mount(&server)
                .await;
        }
        let key = Uuid::nil();
        let invoice = |customer| OneOffInvoice {
            key,
            customer,
            description: "Consultation",
            amount_cents: 10_000,
            days_until_due: 14,
            metadata: ("navigator_purchase_id", key.to_string()),
        };
        let stripe = client(&server);
        let refused = |result: Result<SentInvoice, BillingError>, reason: &str| matches!(result, Err(BillingError::Provider(message)) if message.contains(reason));
        assert!(refused(
            stripe
                .send_one_off_invoice(&invoice(InvoiceCustomer::New {
                    name: "Synthetic Client",
                    email: "client@example.com",
                }))
                .await,
            "invalid customer"
        ));
        assert!(refused(
            stripe
                .send_one_off_invoice(&invoice(InvoiceCustomer::Existing("cus_synthetic")))
                .await,
            "invalid invoice"
        ));
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.url.path() != "/v1/invoiceitems"));
    }

    /// The draft update that limits an invoice to ACH before it is finalized.
    async fn accept_ach(server: &MockServer, id: &str) {
        Mock::given(matchers::method("POST"))
            .and(matchers::path(format!("/v1/invoices/{id}")))
            .and(matchers::body_string(
                "payment_settings%5Bpayment_method_types%5D%5B0%5D=us_bank_account",
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id": id, "livemode": false})),
            )
            .expect(1)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn a_draft_stripe_will_not_limit_to_ach_is_never_finalized() {
        let server = MockServer::start().await;
        Mock::given(matchers::path("/v1/invoices/in_synthetic"))
            .respond_with(ResponseTemplate::new(400))
            .expect(1)
            .mount(&server)
            .await;
        assert!(client(&server)
            .finalize_and_send(Uuid::nil(), "in_synthetic", None, PaymentMethods::AchOnly)
            .await
            .is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_replacement_with_a_changed_stripe_total_is_never_sent() {
        let server = MockServer::start().await;
        accept_ach(&server, "in_synthetic").await;
        Mock::given(matchers::method("POST"))
            .and(matchers::path("/v1/invoices/in_synthetic/finalize"))
            .respond_with(ResponseTemplate::new(200).set_body_json(sent("open", 0)))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(matchers::path("/v1/invoices/in_synthetic/send"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let error = client(&server)
            .finalize_and_send(
                Uuid::nil(),
                "in_synthetic",
                Some(7_500),
                PaymentMethods::AchOnly,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Replacement balance differs"));
    }

    #[tokio::test]
    async fn finalize_sends_a_balance_once_and_records_a_zero_invoice_without_sending() {
        let server = MockServer::start().await;
        accept_ach(&server, "in_synthetic").await;
        Mock::given(matchers::method("POST"))
            .and(matchers::path("/v1/invoices/in_synthetic/finalize"))
            .respond_with(ResponseTemplate::new(200).set_body_json(sent("open", 0)))
            .mount(&server)
            .await;
        Mock::given(matchers::method("POST"))
            .and(matchers::path("/v1/invoices/in_synthetic/send"))
            .and(matchers::header(
                "Idempotency-Key",
                format!("{}/send", Uuid::nil()).as_str(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(sent("open", 0)))
            .expect(1)
            .mount(&server)
            .await;
        let invoice = client(&server)
            .finalize_and_send(
                Uuid::nil(),
                "in_synthetic",
                Some(10_000),
                PaymentMethods::AchOnly,
            )
            .await
            .unwrap();
        assert_eq!((invoice.status.as_str(), invoice.total), ("open", 10_000));

        let zero = MockServer::start().await;
        accept_ach(&zero, "in_zero").await;
        let mut paid = sent("paid", 0);
        paid["id"] = json!("in_zero");
        paid["total"] = json!(0);
        Mock::given(matchers::method("POST"))
            .and(matchers::path("/v1/invoices/in_zero/finalize"))
            .respond_with(ResponseTemplate::new(200).set_body_json(paid))
            .mount(&zero)
            .await;
        Mock::given(matchers::path("/v1/invoices/in_zero/send"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&zero)
            .await;
        let recorded = client(&zero)
            .finalize_and_send(Uuid::nil(), "in_zero", None, PaymentMethods::AchOnly)
            .await
            .unwrap();
        assert_eq!(recorded.status, "paid");

        let error = client(&zero)
            .finalize_and_send(Uuid::nil(), "not-an-invoice", None, PaymentMethods::AchOnly)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("invalid invoice identity"),
            "{error}"
        );

        let draft = MockServer::start().await;
        accept_ach(&draft, "in_synthetic").await;
        Mock::given(matchers::method("POST"))
            .and(matchers::path("/v1/invoices/in_synthetic/finalize"))
            .respond_with(ResponseTemplate::new(200).set_body_json(sent("draft", 0)))
            .mount(&draft)
            .await;
        let error = client(&draft)
            .finalize_and_send(Uuid::nil(), "in_synthetic", None, PaymentMethods::AchOnly)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("does not match the request"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_trust_account_must_be_separate_and_confirmed() {
        let server = MockServer::start().await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/account"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"acct_Platform"})))
            .mount(&server)
            .await;
        for id in ["acct_Platform", "not_an_account"] {
            let error = client(&server).on_connected_trust(id).await.err();
            let error = error.expect("the platform's own account is refused");
            assert!(
                error
                    .to_string()
                    .contains("separate connected trust account"),
                "{error}"
            );
        }
        let error = client(&server).on_connected_trust("acct_Trust").await.err();
        let error = error.expect("an unconfirmed trust account is refused");
        assert!(error.to_string().contains("identity mismatch"), "{error}");

        let invalid = MockServer::start().await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/account"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"cus_wrong"})))
            .mount(&invalid)
            .await;
        let error = client(&invalid).account_id().await.unwrap_err();
        assert!(
            error.to_string().contains("invalid account identity"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn only_a_full_usd_payment_of_the_requested_total_reads_as_paid() {
        let server = MockServer::start().await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_synthetic"))
            .respond_with(ResponseTemplate::new(200).set_body_json(sent("paid", 10_000)))
            .mount(&server)
            .await;
        let stripe = client(&server);
        assert!(stripe
            .invoice_state("in_synthetic", 10_000)
            .await
            .unwrap()
            .paid(10_000));
        assert!(stripe.invoice_state("in_synthetic", 9_000).await.is_err());
        assert!(stripe
            .invoice_state("not_an_invoice", 10_000)
            .await
            .is_err());
        let mut partial: SentInvoice = serde_json::from_value(sent("open", 5_000)).unwrap();
        assert!(!partial.paid(10_000));
        partial.status = "paid".into();
        assert!(!partial.paid(10_000), "a short payment never activates");
        let foreign = MockServer::start().await;
        Mock::given(matchers::method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"in_other", "livemode":false, "status":"paid", "currency":"usd",
                "total":10000, "amount_paid":10000, "hosted_invoice_url":"https://evil.example/i"})))
            .mount(&foreign)
            .await;
        assert!(client(&foreign)
            .invoice_state("in_other", 10_000)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_deleted_invoice_reads_as_missing_and_other_failures_stay_provider_errors() {
        let server = MockServer::start().await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_deleted"))
            .respond_with(ResponseTemplate::new(404).set_body_json(json!({
                "error": {"code": "resource_missing", "type": "invalid_request_error"}})))
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_unavailable"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let stripe = client(&server);
        assert!(matches!(
            stripe.invoice_snapshot("in_deleted").await,
            Err(BillingError::Missing)
        ));
        assert!(matches!(
            stripe.invoice_snapshot("in_unavailable").await,
            Err(BillingError::Provider(_))
        ));
    }

    #[tokio::test]
    async fn an_invoice_deleted_in_stripe_reads_as_gone_and_a_foreign_snapshot_is_refused() {
        let server = MockServer::start().await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_synthetic"))
            .respond_with(ResponseTemplate::new(200).set_body_json(sent("draft", 0)))
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_deleted"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_unavailable"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let mut euro = sent("draft", 0);
        euro["id"] = json!("in_euro");
        euro["currency"] = json!("eur");
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_euro"))
            .respond_with(ResponseTemplate::new(200).set_body_json(euro))
            .mount(&server)
            .await;
        let stripe = client(&server);
        let found = stripe.invoice_if_exists("in_synthetic").await.unwrap();
        assert_eq!(
            found.map(|invoice| invoice.status).as_deref(),
            Some("draft")
        );
        assert!(stripe
            .invoice_if_exists("in_deleted")
            .await
            .unwrap()
            .is_none());
        assert!(matches!(
            stripe.invoice_if_exists("in_unavailable").await,
            Err(BillingError::Provider(_))
        ));
        // An invoice not in dollars, or an identity that could leave the invoice path, is refused.
        assert!(stripe.invoice_if_exists("in_euro").await.is_err());
        assert!(stripe.invoice_if_exists("../customers").await.is_err());
    }

    #[tokio::test]
    async fn a_draft_is_deleted_once_and_a_draft_stripe_no_longer_has_is_already_deleted() {
        let server = MockServer::start().await;
        for (id, status, body) in [
            (
                "in_synthetic",
                200,
                json!({"id":"in_synthetic", "deleted":true}),
            ),
            ("in_gone", 404, json!({})),
            ("in_kept", 200, json!({"id":"in_kept", "deleted":false})),
            ("in_swapped", 200, json!({"id":"in_other", "deleted":true})),
            ("in_unavailable", 500, json!({})),
        ] {
            Mock::given(matchers::method("DELETE"))
                .and(matchers::path(format!("/v1/invoices/{id}")))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
        }
        let stripe = client(&server);
        stripe.delete_draft("in_synthetic").await.unwrap();
        stripe.delete_draft("in_gone").await.unwrap();
        for refused in ["in_kept", "in_swapped", "in_unavailable", "not_an_invoice"] {
            assert!(stripe.delete_draft(refused).await.is_err(), "{refused}");
        }
    }

    #[tokio::test]
    async fn a_draft_edit_changes_terms_and_replaces_lines_only_while_it_stays_a_draft() {
        let server = MockServer::start().await;
        let draft = |id: &str, status: &str, total: i64, subtotal: i64| {
            json!({"id": id, "livemode": false, "auto_advance": false, "status": status,
                "currency": "usd", "total": total, "subtotal": subtotal})
        };
        let object = |id: &str| json!({"id": id, "livemode": false});
        let lines = |ids: &[&str], more: bool| json!({"data": ids.iter().map(|id| object(id)).collect::<Vec<_>>(), "has_more": more});
        // The exact writes for one draft, mounted ahead of the stand-ins below.
        for (path, fields) in [
            ("", vec!["due_date=1798761599", "description=Thank+you"]),
            (
                "/remove_lines",
                vec![
                    "lines%5B0%5D%5Bid%5D=il_old",
                    "lines%5B0%5D%5Bbehavior%5D=delete",
                ],
            ),
            (
                "/add_lines",
                vec![
                    "lines%5B0%5D%5Bamount%5D=5000",
                    "lines%5B1%5D%5Bamount%5D=-500",
                    "lines%5B1%5D%5Bdescription%5D=Courtesy",
                ],
            ),
        ] {
            let mut write = Mock::given(matchers::method("POST"))
                .and(matchers::path(format!("/v1/invoices/in_synthetic{path}")));
            for field in fields {
                write = write.and(matchers::body_string_contains(field));
            }
            write
                .respond_with(ResponseTemplate::new(200).set_body_json(object("in_synthetic")))
                .expect(1)
                .mount(&server)
                .await;
        }
        for (id, status, total, subtotal, held, more) in [
            ("in_synthetic", "draft", 4_500, 4_500, vec!["il_old"], false),
            ("in_empty", "draft", 4_000, 4_500, vec![], false),
            ("in_short", "draft", 100, 100, vec![], false),
            ("in_open", "open", 4_500, 4_500, vec![], false),
            ("in_long", "draft", 4_500, 4_500, vec!["il_old"], true),
        ] {
            for (method, path, body) in [
                ("POST", format!("/v1/invoices/{id}"), object(id)),
                (
                    "GET",
                    format!("/v1/invoices/{id}"),
                    draft(id, status, total, subtotal),
                ),
                (
                    "GET",
                    format!("/v1/invoices/{id}/lines"),
                    lines(&held, more),
                ),
                ("POST", format!("/v1/invoices/{id}/add_lines"), object(id)),
            ] {
                Mock::given(matchers::method(method))
                    .and(matchers::path(path))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&server)
                    .await;
            }
        }
        let line = |description: &str, quantity: u32, cents: i64| crate::InvoiceLine {
            description: description.into(),
            quantity,
            unit_amount_cents: cents,
            account_code: "200".into(),
            project_cost_id: None,
            cost_source_reference: None,
        };
        let replacement = [line("Consultation", 2, 2_500), line("Courtesy", 1, -500)];
        let stripe = client(&server);
        let edit = DraftEdit {
            due_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 31),
            memo: Some("Thank you"),
            lines: Some(&replacement),
            discounted: false,
        };
        stripe.update_draft("in_synthetic", &edit).await.unwrap();
        // A draft with no lines yet adds only; a promotion code compares the subtotal.
        let discounted = DraftEdit {
            due_date: None,
            memo: None,
            lines: Some(&replacement),
            discounted: true,
        };
        stripe.update_draft("in_empty", &discounted).await.unwrap();
        // Terms alone leave the lines unread.
        let terms = DraftEdit {
            lines: None,
            ..edit
        };
        stripe.update_draft("in_short", &terms).await.unwrap();
        for refused in ["in_short", "in_open", "in_long", "not_an_invoice"] {
            assert!(
                stripe.update_draft(refused, &edit).await.is_err(),
                "{refused}"
            );
        }
    }

    #[tokio::test]
    async fn a_finalized_invoice_is_sent_under_the_full_sends_key_and_a_mismatch_is_refused() {
        let server = MockServer::start().await;
        let key = Uuid::nil();
        for (id, body) in [
            ("in_synthetic", sent("open", 0)),
            ("in_draft", {
                let mut body = sent("draft", 0);
                body["id"] = json!("in_draft");
                body
            }),
            ("in_swapped", sent("open", 0)),
        ] {
            Mock::given(matchers::method("POST"))
                .and(matchers::path(format!("/v1/invoices/{id}/send")))
                .and(matchers::header("Idempotency-Key", format!("{key}/send")))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
        }
        let stripe = client(&server);
        let invoice = stripe.send_finalized(key, "in_synthetic").await.unwrap();
        assert_eq!(invoice.status, "open");
        for refused in ["in_draft", "in_swapped", "../customers"] {
            assert!(
                stripe.send_finalized(key, refused).await.is_err(),
                "{refused}"
            );
        }
    }

    /// Mount one paged `GET` read: the first page when no cursor is sent, the second after `cursor`.
    async fn mount_pages(
        server: &MockServer,
        route: &str,
        cursor: &str,
        first: serde_json::Value,
        second: serde_json::Value,
    ) {
        Mock::given(matchers::method("GET"))
            .and(matchers::path(route))
            .and(matchers::query_param("starting_after", cursor))
            .respond_with(ResponseTemplate::new(200).set_body_json(second))
            .with_priority(1)
            .mount(server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(first))
            .with_priority(2)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn payment_charge_and_refund_reads_follow_every_page_and_refuse_foreign_rows() {
        let server = MockServer::start().await;
        let payment = |id: &str, invoice: &str| {
            json!({"id": id, "amount_paid": 5000, "status_transitions": {"paid_at": 1_700_000_000},
                "payment": {"type": "payment_intent", "payment_intent": format!("pi_{id}")},
                "invoice": invoice, "livemode": false, "currency": "usd", "status": "paid"})
        };
        mount_pages(
            &server,
            "/v1/invoice_payments",
            "inpay_one",
            json!({"has_more": true, "data": [payment("inpay_one", "in_synthetic")]}),
            json!({"has_more": false, "data": [payment("inpay_two", "in_synthetic")]}),
        )
        .await;
        let charge = |id: &str, intent: &str| json!({"id": id, "amount_refunded": 0, "payment_intent": intent, "livemode": false});
        mount_pages(
            &server,
            "/v1/charges",
            "ch_one",
            json!({"has_more": true, "data": [charge("ch_one", "pi_inpay_one")]}),
            json!({"has_more": false, "data": [charge("ch_two", "pi_other")]}),
        )
        .await;
        let refund = |id: &str| {
            json!({"id": id, "amount": 100, "created": 1_700_000_000, "status": "succeeded",
                "charge": "ch_one", "livemode": false, "balance_transaction": {"fee": 0}})
        };
        mount_pages(
            &server,
            "/v1/refunds",
            "re_one",
            json!({"has_more": true, "data": [refund("re_one")]}),
            json!({"has_more": true, "data": []}),
        )
        .await;
        let stripe = client(&server);

        let payments = stripe.invoice_payments("in_synthetic").await.unwrap();
        assert_eq!(
            payments.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["inpay_one", "inpay_two"]
        );
        assert!(stripe.invoice_payments("in_other").await.is_err());
        assert!(stripe.invoice_payments("../charges").await.is_err());

        assert!(matches!(
            stripe.invoice_charges("in_synthetic").await,
            Err(BillingError::Provider(message)) if message.contains("does not match")
        ));
        assert!(stripe.invoice_charges("ch_one").await.is_err());

        assert!(matches!(
            stripe.charge_refunds("ch_one").await,
            Err(BillingError::Provider(message)) if message.contains("did not advance")
        ));
        assert!(stripe.charge_refunds("in_synthetic").await.is_err());
    }

    /// A page that promises more but carries no row to anchor on is refused
    /// on every paginated read, and a single final page is returned whole.
    #[tokio::test]
    async fn stalled_pages_are_refused_and_final_pages_are_returned() {
        let server = MockServer::start().await;
        let stalled = json!({"has_more": true, "data": []});
        let ach = json!({"has_more": false, "data": [{
            "id": "inpay_ach", "amount_paid": 100, "status_transitions": {"paid_at": 1_700_000_000},
            "payment": {"payment_intent": "pi_ach"}, "invoice": "in_ach", "livemode": false,
            "currency": "usd", "status": "paid"}, {
            "id": "inpay_open", "amount_paid": null, "status_transitions": {"paid_at": null},
            "payment": {"payment_intent": "pi_clearing"}, "invoice": "in_ach", "livemode": false,
            "currency": "usd", "status": "open"}, {
            "id": "inpay_credit", "amount_paid": 100, "status_transitions": {"paid_at": 1_700_000_000},
            "payment": {}, "invoice": "in_ach", "livemode": false,
            "currency": "usd", "status": "paid"}]});
        Mock::given(matchers::path("/v1/invoice_payments"))
            .and(matchers::query_param("invoice", "in_ach"))
            .respond_with(ResponseTemplate::new(200).set_body_json(ach))
            .with_priority(1)
            .mount(&server)
            .await;
        for endpoint in ["/v1/customers", "/v1/events", "/v1/invoice_payments"] {
            Mock::given(matchers::method("GET"))
                .and(matchers::path(endpoint))
                .respond_with(ResponseTemplate::new(200).set_body_json(stalled.clone()))
                .mount(&server)
                .await;
        }
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/charges"))
            .and(matchers::query_param("payment_intent", "pi_stalled"))
            .respond_with(ResponseTemplate::new(200).set_body_json(stalled.clone()))
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/charges"))
            .and(matchers::query_param("payment_intent", "pi_ach"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"has_more": false,
                "data": [{"id": "py_one", "payment_intent": "pi_ach", "livemode": false}]})),
            )
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/charges"))
            .and(matchers::query_param("payment_intent", "pi_clearing"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"has_more": false,
                "data": [{"id": "py_clearing", "payment_intent": "pi_clearing", "livemode": false,
                    "status": "pending", "amount": 100, "created": 1_700_000_000}]})),
            )
            .mount(&server)
            .await;
        let refund = |charge: &str| {
            json!({"id": "pyr_one", "amount": 100, "created": 1_700_000_000,
                "status": "succeeded", "charge": charge, "livemode": false})
        };
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/refunds"))
            .and(matchers::query_param("charge", "py_one"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"has_more": false, "data": [refund("py_one")]})),
            )
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/refunds"))
            .and(matchers::query_param("charge", "ch_two"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"has_more": false, "data": [refund("ch_one")]})),
            )
            .mount(&server)
            .await;
        let stripe = client(&server);
        let stalled = |result: Result<(), BillingError>| matches!(result, Err(BillingError::Provider(message)) if message.contains("did not advance"));
        assert!(stalled(stripe.list_customers().await.map(drop)));
        assert!(stalled(
            stripe
                .invoice_was_sent("acct_synthetic", "in_synthetic", 0)
                .await
                .map(drop)
        ));
        assert!(stalled(
            stripe.invoice_payments("in_synthetic").await.map(drop)
        ));
        assert!(stalled(
            stripe.payment_charges("pi_stalled").await.map(drop)
        ));
        let foreign = stripe.payment_charges("ch_one").await.unwrap_err();
        assert!(foreign.to_string().contains("invalid payment identity"));
        // A payment with no intent, such as an applied credit, has no charge.
        let charges = stripe.invoice_charges("in_ach").await.unwrap();
        assert_eq!(charges.len(), 2);
        assert_eq!(charges[0].id, "py_one");
        // A debit still clearing is read before the payment is credited.
        assert_eq!(charges[1].id, "py_clearing");
        assert_eq!(charges[1].status, "pending");
        let refunds = stripe.charge_refunds("py_one").await.unwrap();
        assert_eq!(refunds.len(), 1);
        assert!(matches!(
            stripe.charge_refunds("ch_two").await,
            Err(BillingError::Provider(message)) if message.contains("does not match")
        ));
    }

    #[tokio::test]
    async fn an_unavailable_or_non_pdf_invoice_document_is_refused() {
        let server = MockServer::start().await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/invoice/missing/pdf"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/invoice/page/pdf"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html></html>"))
            .mount(&server)
            .await;
        let stripe = client(&server);
        for name in ["missing", "page"] {
            let pdf = FinalizedInvoicePdf {
                number: "INV-42",
                url: Url::parse(&format!("{}/invoice/{name}/pdf", server.uri())).unwrap(),
            };
            assert!(matches!(
                stripe.download_invoice_pdf(&pdf).await,
                Err(BillingError::Provider(message)) if message.contains("PDF unavailable")
            ));
        }
    }

    #[tokio::test]
    async fn a_composed_draft_applies_only_an_active_promotion_code_in_this_mode() {
        let server = MockServer::start().await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/promotion_codes"))
            .and(matchers::query_param("code", "WELCOME"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
                {"id": "promo_live", "livemode": true},
                {"id": "promo_synthetic", "livemode": false}
            ]})))
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/promotion_codes"))
            .and(matchers::query_param("code", "EXPIRED"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
            .mount(&server)
            .await;
        Mock::given(matchers::method("POST"))
            .and(matchers::path("/v1/invoices"))
            .and(matchers::body_string_contains(
                "discounts%5B0%5D%5Bpromotion_code%5D=promo_synthetic",
            ))
            .and(matchers::body_string_contains("description=Reviewed+memo"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id": "in_composed", "livemode": false})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(matchers::method("POST"))
            .and(matchers::path("/v1/invoiceitems"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id": "ii_synthetic", "livemode": false})),
            )
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/v1/invoices/in_composed"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "in_composed", "livemode": false, "auto_advance": false, "status": "draft",
                "currency": "usd", "total": 4000, "subtotal": 5000
            })))
            .mount(&server)
            .await;
        let line = |description: &str, cents: i64| crate::InvoiceLine {
            description: description.into(),
            quantity: 1,
            unit_amount_cents: cents,
            account_code: "200".into(),
            project_cost_id: None,
            cost_source_reference: None,
        };
        let request = InvoiceRequest {
            contact_id: None,
            contact_name: "Example Client".into(),
            contact_email: "client@example.com".into(),
            reference: "example".into(),
            issued_date: None,
            due_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 31),
            line_items: vec![line("Reviewed work", 6000), line("Courtesy credit", -1000)],
        };
        let draft = |code| ComposedDraft {
            request: &request,
            customer: "cus_synthetic",
            promotion_code: Some(code),
            memo: Some("Reviewed memo"),
            payment_methods: PaymentMethods::AchOnly,
        };
        let stripe = client(&server);
        assert_eq!(
            stripe
                .create_composed_draft(Uuid::nil(), &draft("WELCOME"))
                .await
                .unwrap()
                .0,
            "in_composed"
        );
        for refused in ["EXPIRED", "", "not a code", &"A".repeat(65)] {
            assert!(
                stripe
                    .create_composed_draft(Uuid::nil(), &draft(refused))
                    .await
                    .is_err(),
                "{refused}"
            );
        }
    }

    #[tokio::test]
    async fn closing_an_invoice_voids_or_writes_it_off_only_as_stripe_confirms() {
        let server = MockServer::start().await;
        let key = Uuid::nil();
        for (verb, status) in [("void", "void"), ("mark_uncollectible", "open")] {
            Mock::given(matchers::method("POST"))
                .and(matchers::path(format!("/v1/invoices/in_synthetic/{verb}")))
                .and(matchers::header("Idempotency-Key", format!("{key}/{verb}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(sent(status, 0)))
                .expect(1)
                .mount(&server)
                .await;
        }
        let stripe = client(&server);
        stripe
            .close_invoice(key, "in_synthetic", false)
            .await
            .unwrap();
        assert!(stripe
            .close_invoice(key, "in_synthetic", true)
            .await
            .is_err());
        assert!(stripe.close_invoice(key, "../void", false).await.is_err());
    }

    #[tokio::test]
    async fn the_customer_list_follows_its_cursor_and_refuses_repeated_rows() {
        let server = MockServer::start().await;
        let customer =
            |id: &str| json!({"id": id, "livemode": false, "name": "Example", "email": null});
        mount_pages(
            &server,
            "/v1/customers",
            "cus_one",
            json!({"has_more": true, "data": [customer("cus_one")]}),
            json!({"has_more": false, "data": [customer("cus_two")]}),
        )
        .await;
        let ids = client(&server)
            .list_customers()
            .await
            .unwrap()
            .into_iter()
            .map(|customer| customer.id)
            .collect::<Vec<_>>();
        assert_eq!(ids, ["cus_one", "cus_two"]);

        let repeated = MockServer::start().await;
        mount_pages(
            &repeated,
            "/v1/customers",
            "cus_one",
            json!({"has_more": true, "data": [customer("cus_one")]}),
            json!({"has_more": true, "data": [customer("cus_one")]}),
        )
        .await;
        assert!(client(&repeated).list_customers().await.is_err());
    }

    #[tokio::test]
    async fn a_snapshot_reads_only_the_named_usd_invoice_and_an_existing_customer_must_be_stripes()
    {
        let server = MockServer::start().await;
        let mut euro = sent("draft", 0);
        euro["id"] = json!("in_euro");
        euro["currency"] = json!("eur");
        for (id, body) in [("in_synthetic", sent("draft", 0)), ("in_euro", euro)] {
            Mock::given(matchers::method("GET"))
                .and(matchers::path(format!("/v1/invoices/{id}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
        let stripe = client(&server);
        assert_eq!(
            stripe
                .invoice_snapshot("in_synthetic")
                .await
                .unwrap()
                .status,
            "draft"
        );
        assert!(stripe.invoice_snapshot("in_euro").await.is_err());
        assert!(stripe.invoice_snapshot("cus_synthetic").await.is_err());
        let one_off = |customer| OneOffInvoice {
            key: Uuid::nil(),
            customer,
            description: "Consultation",
            amount_cents: 10_000,
            days_until_due: 14,
            metadata: ("navigator_purchase_id", Uuid::nil().to_string()),
        };
        assert!(stripe
            .send_one_off_invoice(&one_off(InvoiceCustomer::Existing("acct_synthetic")))
            .await
            .is_err());
        let free = OneOffInvoice {
            amount_cents: 0,
            ..one_off(InvoiceCustomer::Existing("cus_synthetic"))
        };
        assert!(stripe.send_one_off_invoice(&free).await.is_err());
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.method.as_str() == "GET"));
        for (status, holds) in [
            ("needs_response", true),
            ("under_review", true),
            ("warning_under_review", true),
            ("won", false),
            ("lost", true),
        ] {
            let dispute = ChargeDispute {
                id: "dp_synthetic".into(),
                amount: 100,
                created: 0,
                status: status.into(),
                reason: None,
                balance_transactions: Vec::new(),
            };
            assert_eq!(dispute.holds_invoice(), holds, "{status}");
        }
    }

    /// Recovery finds nothing for a malformed customer, an empty search, or
    /// a match that belongs to another customer.
    #[tokio::test]
    async fn draft_recovery_finds_nothing_without_one_exact_match() {
        let request = InvoiceRequest {
            contact_id: None,
            contact_name: "Example".into(),
            contact_email: "test@example.invalid".into(),
            reference: "example".into(),
            issued_date: None,
            due_date: None,
            line_items: Vec::new(),
        };
        let found = |data: serde_json::Value| async move {
            let server = MockServer::start().await;
            Mock::given(matchers::method("GET"))
                .and(matchers::path("/v1/invoices/search"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"has_more": false, "data": data})),
                )
                .mount(&server)
                .await;
            let mut client = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
            client.base = Url::parse(&format!("{}/v1/", server.uri())).unwrap();
            (client, server)
        };
        let (client, server) = found(json!([])).await;
        assert!(client
            .recover_draft(Uuid::nil(), &request, "not-a-customer")
            .await
            .unwrap()
            .is_none());
        assert!(server.received_requests().await.unwrap().is_empty());
        assert!(client
            .recover_draft(Uuid::nil(), &request, "cus_Example")
            .await
            .unwrap()
            .is_none());
        let (client, _server) = found(json!([{"id":"in_Example","livemode":false,"status":"draft",
            "auto_advance":false,"currency":"usd","total":250,"customer":"cus_Other",
            "metadata":{"navigator_batch_id":Uuid::nil().to_string()}}]))
        .await;
        assert!(client
            .recover_draft(Uuid::nil(), &request, "cus_Example")
            .await
            .unwrap()
            .is_none());
    }

    fn composed(due_date: Option<chrono::NaiveDate>, amounts: &[(u32, i64)]) -> InvoiceRequest {
        InvoiceRequest {
            contact_id: None,
            contact_name: "Example".into(),
            contact_email: "test@example.invalid".into(),
            reference: "example".into(),
            issued_date: None,
            due_date,
            line_items: amounts
                .iter()
                .map(|(quantity, cents)| crate::InvoiceLine {
                    description: "Reviewed work".into(),
                    quantity: *quantity,
                    unit_amount_cents: *cents,
                    account_code: "200".into(),
                    project_cost_id: None,
                    cost_source_reference: None,
                })
                .collect(),
        }
    }

    /// A draft without a due date is refused before Stripe is called, and a
    /// line or total past the integer range never becomes an invoice item.
    #[tokio::test]
    async fn a_draft_without_a_due_date_or_with_an_overflowing_total_is_refused() {
        let server = MockServer::start().await;
        Mock::given(matchers::path("/v1/invoices"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id":"in_synthetic","livemode":false})),
            )
            .mount(&server)
            .await;
        Mock::given(matchers::path("/v1/invoiceitems"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id":"ii_synthetic","livemode":false})),
            )
            .mount(&server)
            .await;
        let client = client(&server);
        let undated = composed(None, &[(1, 100)]);
        let draft = ComposedDraft {
            request: &undated,
            customer: "cus_Example",
            promotion_code: None,
            memo: None,
            payment_methods: PaymentMethods::AchOnly,
        };
        for refused in [
            client
                .create_draft(Uuid::nil(), &undated, "cus_Example")
                .await,
            client.create_composed_draft(Uuid::nil(), &draft).await,
        ] {
            let message = refused.err().unwrap().to_string();
            assert!(message.contains("invoice due date missing"));
        }
        assert!(server.received_requests().await.unwrap().is_empty());

        let due = chrono::NaiveDate::from_ymd_opt(2026, 11, 30);
        for (amounts, expected) in [
            (vec![(2, i64::MAX)], "invoice line amount overflow"),
            (vec![(1, i64::MAX), (1, 1)], "invoice total overflow"),
        ] {
            let refused = client
                .create_draft(Uuid::nil(), &composed(due, &amounts), "cus_Example")
                .await;
            assert!(refused.err().unwrap().to_string().contains(expected));
        }
    }

    /// Stripe's answer to the send must name the finalized invoice, and it
    /// must no longer be a draft.
    #[tokio::test]
    async fn an_invoice_stripe_leaves_in_draft_after_the_send_is_refused() {
        let server = MockServer::start().await;
        accept_ach(&server, "in_synthetic").await;
        for (step, status) in [("finalize", "open"), ("send", "draft")] {
            Mock::given(matchers::path(format!("/v1/invoices/in_synthetic/{step}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(sent(status, 0)))
                .expect(1)
                .mount(&server)
                .await;
        }
        let error = client(&server)
            .finalize_and_send(
                Uuid::nil(),
                "in_synthetic",
                Some(10_000),
                PaymentMethods::AchOnly,
            )
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("Stripe invoice does not match the request"));
    }

    /// Recovery matches the draft's due date and its advance-deposit marker.
    #[tokio::test]
    async fn draft_recovery_requires_the_same_due_date_and_advance_marker() {
        let due = chrono::NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let stamp = due.and_hms_opt(23, 59, 59).unwrap().and_utc().timestamp();
        for (due_date, advance, recovered) in [
            (stamp, "false", true),
            (stamp - 86_400, "false", false),
            (stamp, "true", false),
        ] {
            let server = MockServer::start().await;
            Mock::given(matchers::path("/v1/invoices/search"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "has_more":false,"data":[{"id":"in_synthetic","livemode":false,"status":"draft",
                        "auto_advance":false,"currency":"usd","total":100,"customer":"cus_Example",
                        "due_date":due_date,"metadata":{"navigator_batch_id":Uuid::nil().to_string(),
                        "navigator_advance":advance}}]})))
                .mount(&server)
                .await;
            Mock::given(matchers::path("/v1/invoices/in_synthetic/lines"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "has_more":false,"data":[{"amount":100,"description":"Reviewed work"}]})))
                .mount(&server)
                .await;
            let found = client(&server)
                .recover_draft(
                    Uuid::nil(),
                    &composed(Some(due), &[(1, 100)]),
                    "cus_Example",
                )
                .await
                .unwrap();
            assert_eq!(found.is_some(), recovered);
        }
    }

    /// An unreachable Stripe and an answer that is not JSON are provider
    /// errors, never an empty customer list.
    #[tokio::test]
    async fn an_unreachable_or_garbled_customer_list_is_an_error() {
        assert!(super::api_base(false, Some("not a url")).is_err());
        let mut dead = StripeInvoiceClient::new("sk_test_synthetic", false).unwrap();
        dead.base = Url::parse("http://127.0.0.1:1/v1/").unwrap();
        let error = dead.list_customers().await.err().unwrap();
        assert!(error.to_string().contains("Stripe request failed"));

        let server = MockServer::start().await;
        Mock::given(matchers::path("/v1/customers"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;
        let error = client(&server).list_customers().await.err().unwrap();
        assert!(error.to_string().contains("Stripe response invalid"));
    }

    /// Answers every page of Customers with one new row and a promise of more.
    struct EndlessCustomers(std::sync::atomic::AtomicUsize);

    impl wiremock::Respond for EndlessCustomers {
        fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
            let page = self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            ResponseTemplate::new(200).set_body_json(json!({"has_more": true, "data": [
                {"id": format!("cus_{page}"), "livemode": false}
            ]}))
        }
    }

    #[tokio::test]
    async fn a_customer_list_that_never_ends_stops_at_its_page_limit() {
        let server = MockServer::start().await;
        Mock::given(matchers::path("/v1/customers"))
            .respond_with(EndlessCustomers(std::sync::atomic::AtomicUsize::new(0)))
            .expect(1_000)
            .mount(&server)
            .await;
        let error = client(&server).list_customers().await.err().unwrap();
        assert!(error.to_string().contains("exceeded its page limit"));
    }

    #[tokio::test]
    async fn an_oversized_or_unreachable_document_and_a_bad_path_are_refused() {
        let server = MockServer::start().await;
        Mock::given(matchers::path("/invoice/large/pdf"))
            .respond_with(
                ResponseTemplate::new(200).set_body_bytes(vec![b'%'; 20 * 1024 * 1024 + 1]),
            )
            .mount(&server)
            .await;
        let stripe = client(&server);
        for url in [
            format!("{}/invoice/large/pdf", server.uri()),
            crate::hangs_up_mid_body(),
            "http://127.0.0.1:1/pdf".to_owned(),
        ] {
            let pdf = FinalizedInvoicePdf {
                number: "INV-42",
                url: Url::parse(&url).unwrap(),
            };
            let error = stripe.download_invoice_pdf(&pdf).await.unwrap_err();
            assert!(error.to_string().contains("PDF unavailable"), "{url}");
        }
        let error = stripe
            .call::<serde_json::Value>(Method::GET, "//[", None, &[])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("API path invalid"));
    }
}
