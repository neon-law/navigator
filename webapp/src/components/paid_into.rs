//! Which bank account an invoice's payment lands in.
//!
//! Teal marks client money in a state's trust account (IOLTA) and amber marks the Firm's own Operating account. The
//! mark and the name say the same thing in words, so the color is never the only signal.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// The account a Matter Invoice collects into.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PaidInto {
    /// The IOLTA of a two-letter state; `None` when the invoice's account is no longer a configured route.
    Trust(Option<String>),
    Operating,
}

impl PaidInto {
    /// A trust draft's account. Nevada predates recorded trust states.
    #[must_use]
    pub fn trust(state: Option<&str>) -> Self {
        Self::Trust(Some(state.unwrap_or("NV").to_owned()))
    }

    /// Where this invoice was drafted to collect, naming its state from the Firm's trust `routes`. `None` for money
    /// recorded outside Stripe.
    #[cfg(feature = "server")]
    #[must_use]
    pub fn of_invoice(
        invoice: &store::matter_invoices::MatterInvoice,
        routes: &[store::firm_secrets::TrustRoute],
    ) -> Option<Self> {
        let account = invoice.stripe_account_id.as_deref()?;
        let state = routes
            .iter()
            .find(|route| route.account == account)
            .map(|route| route.state.clone());
        match invoice.destination.as_deref() {
            Some("operating") => Some(Self::Operating),
            Some("trust") => Some(Self::Trust(state)),
            _ => state.map(|state| Self::Trust(Some(state))),
        }
    }

    /// `Nevada IOLTA`, `Operating`.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Operating => "Operating".to_owned(),
            Self::Trust(None) => "Client trust account".to_owned(),
            Self::Trust(Some(state)) => {
                let state = match state.as_str() {
                    "CA" => "California",
                    "NV" => "Nevada",
                    "NY" => "New York",
                    "WA" => "Washington",
                    other => other,
                };
                format!("{state} IOLTA")
            }
        }
    }

    fn mark(&self) -> &str {
        match self {
            Self::Operating => "OP",
            Self::Trust(state) => state.as_deref().unwrap_or("TR"),
        }
    }

    const fn tone(&self) -> &'static str {
        match self {
            Self::Operating => "operating",
            Self::Trust(_) => "trust",
        }
    }
}

/// The account as a compact label, for a table row or a stat.
#[component]
pub fn PaidIntoChip(account: PaidInto) -> Element {
    rsx! {
        span { class: "paid-into-chip paid-into--{account.tone()}",
            span { class: "paid-into__mark", "aria-hidden": "true", "{account.mark()}" }
            "{account.name()}"
        }
    }
}

/// The path a client's payment takes, shown before a draft is created.
#[component]
pub fn PaidIntoPath(account: PaidInto, #[props(default)] total: Option<String>) -> Element {
    let trust = matches!(account, PaidInto::Trust(_));
    rsx! {
        section { class: "paid-into paid-into--{account.tone()}", "aria-label": "Where this payment goes",
            ol { class: "paid-into__path",
                li {
                    span { class: "paid-into__label", "Client pays" }
                    strong { {total.unwrap_or_else(|| "The advance".to_owned())} }
                    span { class: "paid-into__note", "By ACH bank transfer" }
                }
                li { class: "paid-into__account", "aria-current": "step",
                    span { class: "paid-into__mark", "aria-hidden": "true", "{account.mark()}" }
                    div {
                        span { class: "paid-into__label", "Paid into" }
                        strong { "{account.name()}" }
                        span { class: "paid-into__note",
                            if trust { "Client trust account" } else { "The Firm’s own account, for earned work only" }
                        }
                    }
                }
                if trust {
                    li {
                        span { class: "paid-into__label", "Once earned" }
                        strong { "Operating" }
                        span { class: "paid-into__note", "Moved by bank transfer" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_account_is_named_in_words() {
        for (account, name, mark) in [
            (PaidInto::trust(None), "Nevada IOLTA", "NV"),
            (PaidInto::trust(Some("CA")), "California IOLTA", "CA"),
            (PaidInto::trust(Some("WA")), "Washington IOLTA", "WA"),
            (PaidInto::trust(Some("NY")), "New York IOLTA", "NY"),
            (PaidInto::trust(Some("TX")), "TX IOLTA", "TX"),
            (PaidInto::Trust(None), "Client trust account", "TR"),
            (PaidInto::Operating, "Operating", "OP"),
        ] {
            let html = dioxus_ssr::render_element(rsx! { PaidIntoChip { account } });
            assert!(
                html.contains(name) && html.contains(&format!(">{mark}<")),
                "{html}"
            );
        }
    }

    #[test]
    fn a_trust_payment_reaches_operating_only_once_earned() {
        let trust = dioxus_ssr::render_element(rsx! {
            PaidIntoPath { account: PaidInto::trust(Some("NV")), total: "$495.00".to_owned() }
        });
        for text in ["$495.00", "By ACH", "Nevada IOLTA", "Once earned"] {
            assert!(trust.contains(text), "{text}");
        }
        let operating = dioxus_ssr::render_element(rsx! {
            PaidIntoPath { account: PaidInto::Operating }
        });
        assert!(operating.contains("The advance") && operating.contains("paid-into--operating"));
        assert!(!operating.contains("Once earned") && !operating.contains("IOLTA"));
    }

    #[cfg(feature = "server")]
    #[test]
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
            PaidInto::of_invoice(&invoice, &routes)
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
}
