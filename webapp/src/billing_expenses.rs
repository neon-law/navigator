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
pub const CATEGORIES: [(&str, &str); 12] = [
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
    ("records_retrieval", "Records retrieval"),
    ("other", "Other expense"),
];

/// A receipt already filed on the matter (in Costs, or filed as a receipt) that no expense names yet. "Record expense"
/// posts the expense against it instead of asking for the file again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiledReceipt {
    pub id: uuid::Uuid,
    /// The file's name, as the Documents tab shows it.
    pub name: String,
    /// The date the name opens with (`2026.11.20_…`), else none.
    pub day: Option<chrono::NaiveDate>,
    /// What an earlier reading saved on the receipt, to prefill the drawer.
    pub amount: String,
    pub payee: String,
    pub category: String,
    /// What the charge was for, as read off the receipt.
    #[serde(default)]
    pub description: String,
}

/// The date a firm file name opens with: `2026.11.20_regal-invoice.pdf` → 2026-11-20.
#[must_use]
pub fn file_name_day(name: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(name.get(..10)?, "%Y.%m.%d").ok()
}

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
    /// The filed receipt "Record expense" opened the drawer for; the drawer opens at once, filled from it.
    #[serde(default)]
    pub receipt: Option<FiledReceipt>,
    /// On a matter: the receipts filed there that no expense names yet, each with its own "Record expense".
    #[serde(default)]
    pub pending: Vec<FiledReceipt>,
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
    let receipt = form.receipt.as_ref();
    let title = if receipt.is_some() {
        "Record expense"
    } else {
        "New expense"
    };
    let day = receipt
        .and_then(|r| r.day)
        .filter(|d| *d <= form.day)
        .unwrap_or(form.day);
    let amount = receipt.map(|r| r.amount.clone()).unwrap_or_default();
    let payee = receipt.map(|r| r.payee.clone()).unwrap_or_default();
    let category = receipt.map(|r| r.category.clone()).unwrap_or_default();
    let description = receipt.map(|r| r.description.clone()).unwrap_or_default();
    rsx! {
        div { class: "drawer", id: "expense-new", role: "dialog", "aria-modal": "true", "aria-label": "{title}", hidden: true,
            "data-open": if receipt.is_some() { "true" },
            div { class: "drawer-head",
                div { h2 { "{title}" } div { class: "muted", style: "font-size:12.5px", if receipt.is_some() { "From the receipt filed in Costs" } else { "A cost the firm paid, with its receipt" } } }
                button { class: "btn ghost x", r#type: "button", "data-close-drawer": "true", "aria-label": "Close", "×" }
            }
            form { class: "drawer-body", id: "expense-form", method: "post", action: PATH, enctype: "multipart/form-data", autocomplete: "off",
                input { r#type: "hidden", name: "_csrf", value: "{form.csrf}" }
                input { r#type: "hidden", name: "return_to", value: "{form.return_to}" }
                input { r#type: "hidden", name: "key", value: "{form.key}" }
                if let Some(r) = receipt { input { r#type: "hidden", name: "receipt_document", value: "{r.id}" } }
                div { label { class: "lbl", r#for: "x-matter", "Matter" }
                    select { class: "field", id: "x-matter", name: "project", required: true,
                        option { value: "", "Choose a matter" }
                        for m in &form.matters {
                            option { value: "{m.code}", selected: form.matters.len() == 1, "{m.name}" }
                        }
                    }
                }
                div { class: "row-2",
                    div { label { class: "lbl", r#for: "x-date", "Date paid" } input { class: "field", r#type: "date", id: "x-date", name: "day", value: "{day}", max: "{form.day}", required: true } }
                    div { label { class: "lbl", r#for: "x-amount", "Amount" }
                        div { class: "money-input",
                            span { class: "muted", "$" }
                            input { class: "field num", id: "x-amount", name: "amount", inputmode: "decimal", placeholder: "0.00", value: "{amount}", required: true, maxlength: 16 }
                        }
                    }
                }
                div { class: "row-2",
                    div { label { class: "lbl", r#for: "x-payee", "Paid to" } input { class: "field", id: "x-payee", name: "payee", placeholder: "Clerk of Court, court reporter…", value: "{payee}", required: true, maxlength: 300 } }
                    div { label { class: "lbl", r#for: "x-category", "Category" }
                        select { class: "field", id: "x-category", name: "category", required: true,
                            for (value, label) in CATEGORIES { option { value, selected: category == value, "{label}" } }
                        }
                    }
                }
                div { label { class: "lbl", r#for: "x-desc", "Description" }
                    textarea { class: "field", id: "x-desc", name: "description", placeholder: "What the charge was for. This is what the client sees on the invoice.", maxlength: 2000, required: true, "{description}" }
                }
                if let Some(r) = receipt {
                    div { span { class: "lbl", "Receipt" }
                        div { class: "field", "{r.name}" }
                        div { class: "help", "Already filed in the matter’s Costs folder. Check the amount against it." }
                    }
                } else {
                    div { label { class: "lbl", r#for: "x-receipt", "Receipt" }
                        input { class: "field", r#type: "file", id: "x-receipt", name: "receipt", accept: "application/pdf,image/*", required: true }
                        div { class: "help", "PDF or photo. It is filed on the matter as the expense’s receipt." }
                    }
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

/// On a matter's Billing tab: the receipts filed in Costs that no expense names yet, each with "Record expense".
pub fn pending_receipts(code: &str, pending: &[FiledReceipt]) -> Element {
    if pending.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "matter-pending-receipts",
            p { class: "small",
                b { if pending.len() == 1 { "1 receipt in Costs has no expense yet" } else { "{pending.len()} receipts in Costs have no expense yet" } }
                span { class: "muted", " · record each to bill it on the next invoice" }
            }
            ul { class: "plain-list",
                for r in pending {
                    li { class: "pending-receipt",
                        div {
                            {receipt_summary(r)}
                            if !r.description.is_empty() { div { class: "small", "{r.description}" } }
                            div { class: "muted small", "{r.name}" }
                        }
                        a { class: "btn sm", href: "/app/projects/{code}/billing?receipt={r.id}", "Record expense" }
                    }
                }
            }
        }
    }
}

/// A receipt's line at a glance: amount, kind of cost, payee and date, as read off it. A receipt nobody has read yet
/// says so, so the row never passes for a described one.
fn receipt_summary(r: &FiledReceipt) -> Element {
    let label = CATEGORIES
        .iter()
        .find(|(value, _)| *value == r.category)
        .map(|(_, label)| *label);
    let mut parts: Vec<String> = Vec::new();
    if let Some(label) = label {
        parts.push(label.to_string());
    }
    if !r.payee.is_empty() {
        parts.push(r.payee.clone());
    }
    if let Some(day) = r.day {
        parts.push(day.format("%b %-d, %Y").to_string());
    }
    let rest = parts.join(" · ");
    rsx! {
        div {
            if r.amount.is_empty() {
                span { class: "muted", "Details not read yet" }
            } else {
                b { class: "num", "{dollars(&r.amount)}" }
            }
            if !rest.is_empty() { " · {rest}" }
        }
    }
}

/// "1875.00" → "$1,875.00".
fn dollars(amount: &str) -> String {
    let (whole, cents) = amount.split_once('.').unwrap_or((amount, "00"));
    let mut grouped = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("${grouped}.{cents}")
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
                    priceable: false,
                })
                .collect(),
            return_to: PATH.into(),
            receipt: None,
            pending: Vec::new(),
        }
    }

    #[test]
    fn a_filed_receipt_opens_the_drawer_filled_without_a_file_picker() {
        let mut form = form(1);
        form.receipt = Some(FiledReceipt {
            id: uuid::Uuid::from_u128(7),
            name: "2026.11.20_regal-invoice.pdf".into(),
            day: file_name_day("2026.11.20_regal-invoice.pdf"),
            amount: "1875.00".into(),
            payee: "Regal Court Reporting".into(),
            category: "deposition_and_court_reporter".into(),
            description: "Deposition deposit".into(),
        });
        let html = dioxus_ssr::render_element(drawer(&form));
        assert!(html.contains("Record expense"));
        assert!(html.contains("data-open=\"true\""));
        assert!(html.contains("name=\"receipt_document\""));
        assert!(!html.contains("type=\"file\""));
        assert!(html.contains("value=\"2026-11-20\""));
        assert!(html.contains("value=\"1875.00\""));
        assert!(html.contains("Regal Court Reporting"));
        let csrf = html.find("name=\"_csrf\"").unwrap();
        assert!(csrf < html.find("name=\"receipt_document\"").unwrap());
    }

    #[test]
    fn an_unrecorded_receipt_reads_at_a_glance() {
        let read = FiledReceipt {
            id: uuid::Uuid::from_u128(7),
            name: "2026.11.01_regal-court-reporting-deposit-receipt.pdf".into(),
            day: file_name_day("2026.11.01_regal.pdf"),
            amount: "1875.00".into(),
            payee: "Regal Court Reporting".into(),
            category: "deposition_and_court_reporter".into(),
            description: "Deposition deposit".into(),
        };
        let unread = FiledReceipt {
            id: uuid::Uuid::from_u128(8),
            name: "2026.11.02_copies.pdf".into(),
            ..FiledReceipt::default()
        };
        let html = dioxus_ssr::render_element(pending_receipts("m", &[read, unread]));
        for shown in [
            "$1,875.00",
            "Deposition and court reporter",
            "Regal Court Reporting",
            "Nov 1, 2026",
            "Deposition deposit",
            "2026.11.01_regal-court-reporting-deposit-receipt.pdf",
            "Details not read yet",
            "2026.11.02_copies.pdf",
        ] {
            assert!(html.contains(shown), "{shown}: {html}");
        }
        assert_eq!(dollars("5.00"), "$5.00");
        assert_eq!(dollars("123456.70"), "$123,456.70");
    }

    #[test]
    fn a_file_name_gives_its_day() {
        assert_eq!(
            file_name_day("2026.11.20_regal.pdf"),
            chrono::NaiveDate::from_ymd_opt(2026, 11, 20)
        );
        assert_eq!(file_name_day("regal.pdf"), None);
        assert_eq!(file_name_day("2026.13.40_x.pdf"), None);
        assert_eq!(file_name_day("é"), None);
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
