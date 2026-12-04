//! Expenses in the redesign: the shared "New expense" drawer and the Billing › Expenses list.
//!
//! An expense is a third-party charge the firm paid for a matter (a filing fee, a court reporter, postage). The
//! lawyer attaches the receipt, and the receipt is the cost's source: it is filed on the matter as a Document of kind
//! receipt and names the cost, so one receipt cannot be charged twice. The same drawer opens from Billing › Expenses
//! and from each matter's Billing tab, as the time-entry drawer does. Confirmed, unbilled expenses ride the matter's
//! next generated invoice.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::billing_entry::EntryMatter;

/// Billing › Expenses, and the route the drawer posts to.
pub const PATH: &str = "/app/portal/expenses";

/// The categories a hand-entered expense may take, as `model::documents::ExpenseCategory` stores them. Model usage
/// is posted by the matter workspace itself, so it is not offered here.
pub const CATEGORIES: [(&str, &str); 11] = [
    ("court_filing_fee", "Court filing fee"),
    ("e_filing_service_fee", "E-filing service fee"),
    (
        "deposition_and_court_reporter",
        "Deposition and court reporter",
    ),
    ("transcript", "Transcript"),
    ("certified_mail_and_postage", "Certified mail and postage"),
    ("process_service", "Process service"),
    ("copies", "Copies"),
    ("travel", "Travel"),
    ("mileage", "Mileage"),
    ("expert_fees", "Expert fees"),
    ("other", "Other expense"),
];

/// What the New expense drawer needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpenseForm {
    pub csrf: String,
    /// The entry's own key: it names the receipt and the cost, so a resubmitted form posts nothing new.
    pub key: uuid::Uuid,
    pub day: chrono::NaiveDate,
    pub matters: Vec<EntryMatter>,
    /// The page to return to after saving: Billing › Expenses or the matter's Billing tab.
    pub return_to: String,
}

/// New expense: opens the drawer. Primary on Billing › Expenses, secondary beside New time entry on a matter.
pub fn new_expense_button(primary: bool) -> Element {
    rsx! {
        button { class: if primary { "btn primary" } else { "btn" }, r#type: "button", "data-new-expense": "true", "+ New expense" }
    }
}

/// The New expense drawer, styled as the time-entry drawer. It posts the receipt with the entry, so the form is
/// multipart and `_csrf` comes first.
pub fn drawer(form: &ExpenseForm) -> Element {
    rsx! {
        div { class: "drawer", id: "expense-new", role: "dialog", "aria-modal": "true", "aria-label": "New expense", hidden: true,
            div { class: "drawer-head",
                div { h2 { "New expense" } div { class: "muted", style: "font-size:12.5px", "A cost the firm paid, with its receipt" } }
                button { class: "btn ghost x", r#type: "button", "data-close-drawer": "true", "aria-label": "Close", "×" }
            }
            form { class: "drawer-body", id: "expense-form", method: "post", action: PATH, enctype: "multipart/form-data", autocomplete: "off",
                input { r#type: "hidden", name: "_csrf", value: "{form.csrf}" }
                input { r#type: "hidden", name: "return_to", value: "{form.return_to}" }
                input { r#type: "hidden", name: "key", value: "{form.key}" }
                div { label { class: "lbl", r#for: "x-matter", "Matter" }
                    select { class: "field", id: "x-matter", name: "project", required: true,
                        option { value: "", "Choose a matter" }
                        for m in &form.matters {
                            option { value: "{m.code}", selected: form.matters.len() == 1, "{m.name}" }
                        }
                    }
                }
                div { class: "row-2",
                    div { label { class: "lbl", r#for: "x-date", "Date paid" } input { class: "field", r#type: "date", id: "x-date", name: "day", value: "{form.day}", max: "{form.day}", required: true } }
                    div { label { class: "lbl", r#for: "x-amount", "Amount" }
                        div { class: "money-input",
                            span { class: "muted", "$" }
                            input { class: "field num", id: "x-amount", name: "amount", inputmode: "decimal", placeholder: "0.00", required: true, maxlength: 16 }
                        }
                    }
                }
                div { class: "row-2",
                    div { label { class: "lbl", r#for: "x-payee", "Paid to" } input { class: "field", id: "x-payee", name: "payee", placeholder: "Clerk of Court, court reporter…", required: true, maxlength: 300 } }
                    div { label { class: "lbl", r#for: "x-category", "Category" }
                        select { class: "field", id: "x-category", name: "category", required: true,
                            for (value, label) in CATEGORIES { option { value, "{label}" } }
                        }
                    }
                }
                div { label { class: "lbl", r#for: "x-desc", "Description" }
                    textarea { class: "field", id: "x-desc", name: "description", placeholder: "What the charge was for. This is what the client sees on the invoice.", maxlength: 2000, required: true }
                }
                div { label { class: "lbl", r#for: "x-receipt", "Receipt" }
                    input { class: "field", r#type: "file", id: "x-receipt", name: "receipt", accept: "application/pdf,image/*", required: true }
                    div { class: "help", "PDF or photo. It is filed on the matter as the expense’s receipt." }
                }
                div { class: "help", "Saved expenses are unbilled until the matter’s next invoice, which includes them." }
            }
            div { class: "drawer-foot",
                span { class: "grow" }
                button { class: "btn", r#type: "button", "data-close-drawer": "true", "Cancel" }
                button { class: "btn primary", r#type: "submit", form: "expense-form", "Save expense" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(matters: usize) -> ExpenseForm {
        ExpenseForm {
            csrf: "t".into(),
            key: uuid::Uuid::nil(),
            day: chrono::NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
            matters: (0..matters)
                .map(|i| EntryMatter {
                    code: format!("m{i}"),
                    name: format!("Matter {i}"),
                    rate_cents: None,
                })
                .collect(),
            return_to: PATH.into(),
        }
    }

    #[test]
    fn the_expense_drawer_posts_a_receipt_with_the_entry() {
        let html = dioxus_ssr::render_element(drawer(&form(2)));
        assert!(html.contains("enctype=\"multipart/form-data\""));
        assert!(html.contains(&format!("action=\"{PATH}\"")));
        // `_csrf` must be the first field the multipart handler reads.
        let csrf = html.find("name=\"_csrf\"").unwrap();
        for field in [
            "return_to",
            "key",
            "project",
            "day",
            "amount",
            "payee",
            "category",
            "description",
            "receipt",
        ] {
            let at = html
                .find(&format!("name=\"{field}\""))
                .unwrap_or_else(|| panic!("{field}"));
            assert!(csrf < at, "{field} comes after _csrf");
        }
        assert!(html.contains("type=\"file\""));
        assert!(
            !html.contains("selected"),
            "two matters: none chosen for the lawyer"
        );
        assert!(!html.contains("ai_model_usage"));
    }

    #[test]
    fn a_matters_own_drawer_starts_on_that_matter() {
        let html = dioxus_ssr::render_element(drawer(&form(1)));
        assert!(html.contains("selected"));
    }
}
