//! Billing's shared pieces in the redesign (the billing prototype, `guieb-shook/billing/v1`): the billing bar, the
//! sidebar's Billing pages, number formats, and the new-entry drawers (Single and Multiple) used by the Dashboard
//! and Time entries. Every drawer posts to the dashboard's save route, which records typed time at once.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// Tenths of an hour, as the billing prototype shows hours (`H()`).
#[must_use]
pub fn hours(minutes: i64) -> String {
    #[allow(
        clippy::cast_precision_loss,
        reason = "minutes are at most a few years of work"
    )]
    let h = minutes as f64 / 60.0;
    format!("{h:.1}")
}

/// Whole dollars with thousands separators, as the prototype's `money(c)`.
#[must_use]
pub fn dollars(cents: i64) -> String {
    money(cents, false)
}

/// Dollars and cents, as the prototype's `money(c, true)`.
#[must_use]
pub fn dollars_cents(cents: i64) -> String {
    money(cents, true)
}

fn money(cents: i64, with_cents: bool) -> String {
    let abs = cents.unsigned_abs();
    let whole = if with_cents {
        abs / 100
    } else {
        (abs + 50) / 100
    };
    let digits = whole.to_string();
    let mut grouped = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let sign = if cents < 0 { "−" } else { "" };
    if with_cents {
        format!("{sign}${grouped}.{:02}", abs % 100)
    } else {
        format!("{sign}${grouped}")
    }
}

/// "Today", "Yesterday" or "Mon, Nov 30", as the prototype's `dayLabel`.
#[must_use]
pub fn day_label(today: chrono::NaiveDate, day: chrono::NaiveDate) -> String {
    if day == today {
        "Today".into()
    } else if Some(day) == today.pred_opt() {
        "Yesterday".into()
    } else {
        day.format("%a, %b %-d").to_string()
    }
}

/// The activities the prototype offers; anyone may type their own.
pub const ACTIVITIES: [&str; 10] = [
    "Research",
    "Analysis",
    "Drafting",
    "Review",
    "Correspondence",
    "Call / conference",
    "Meeting",
    "Court / hearing",
    "Travel",
    "Administrative",
];

/// The redesign's Billing pages, listed under Billing in the sidebar.
#[must_use]
pub fn subnav(current: &str) -> Vec<(String, String, bool)> {
    [
        ("Dashboard", crate::billing_dashboard::PATH),
        ("Time entries", crate::lawyer_dashboard::billing::PATH),
        ("Expenses", crate::billing_expenses::PATH),
        ("Matters", crate::billing_pages::MATTERS_PATH),
        ("Invoices", crate::billing_pages::INVOICES_PATH),
        ("Reports", crate::billing_pages::REPORTS_PATH),
        ("Rates", crate::billing_pages::RATES_PATH),
        ("Settings", crate::billing_pages::SETTINGS_PATH),
    ]
    .into_iter()
    .map(|(label, href)| (label.to_owned(), href.to_owned(), label == current))
    .collect()
}

/// The billing bar under the top bar (the prototype's billing `topbar`): the page name, the timer, and New time entry.
pub fn billing_bar(crumb: &str, can_add: bool) -> Element {
    rsx! {
        header { class: "topbar",
            div { class: "crumbs", b { "{crumb}" } }
            div { class: "spacer" }
            crate::project_billing::TimerControl { place: crate::project_billing::TimerPlace::BillingBar }
            if can_add {
                {new_entry_button()}
            }
        }
    }
}

/// The Edit drawer: correct an unbilled entry's date, hours, description, activity and billable flag before it is
/// invoiced. One drawer serves every row; the billing script fills it from the row it opens and points the form at
/// that entry. The rate stays the one the entry was saved at.
pub fn edit_drawer(csrf: &str, return_to: &str) -> Element {
    rsx! {
        div { class: "drawer", id: "entry-edit", role: "dialog", "aria-modal": "true", "aria-label": "Edit time entry", hidden: true,
            div { class: "drawer-head",
                div { h2 { "Edit time entry" } div { class: "muted", id: "e-matter", style: "font-size:12.5px" } }
                button { class: "btn ghost x", r#type: "button", "data-close-drawer": "true", "aria-label": "Close", "×" }
            }
            form { class: "drawer-body", id: "edit-form", method: "post", action: "", autocomplete: "off",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                input { r#type: "hidden", name: "return_to", value: "{return_to}", "data-return-here": "true" }
                div { class: "row-2",
                    div { label { class: "lbl", r#for: "e-day", "Date" } input { class: "field", r#type: "date", id: "e-day", name: "performed_on", required: true } }
                    div { label { class: "lbl", r#for: "e-act", "Activity" } input { class: "field", id: "e-act", name: "activity", list: "activity-list", placeholder: "Pick or type your own", maxlength: 40 } }
                }
                div { label { class: "lbl", r#for: "e-desc", "Description" }
                    textarea { class: "field", id: "e-desc", name: "description", maxlength: 2000, required: true }
                }
                div { label { class: "lbl", r#for: "e-hours", "Time (hours)" }
                    input { class: "field num", id: "e-hours", name: "hours", inputmode: "decimal", style: "max-width:160px", required: true, maxlength: 32 }
                    div { class: "help", "Tenths of an hour (6 minutes). Type 1.2, 1:15 or 75m; partial tenths round up." }
                }
                label { class: "toggle",
                    input { r#type: "checkbox", id: "e-bill", name: "billable" }
                    span { class: "track" }
                    "Billable"
                }
                div { class: "help", "The entry keeps the rate it was saved at. Its history keeps the earlier version, and once it is on an invoice it can no longer be edited or deleted." }
            }
            div { class: "drawer-foot",
                button { class: "btn danger", id: "e-delete", r#type: "submit", form: "edit-form", formnovalidate: true, "data-delete-entry": "true", "Delete entry" }
                span { class: "grow" }
                button { class: "btn", r#type: "button", "data-close-drawer": "true", "Cancel" }
                button { class: "btn primary", r#type: "submit", form: "edit-form", "Save changes" }
            }
        }
    }
}

/// The billing pages' stylesheet and script, versioned by release so a deploy reaches browsers at once instead of after
/// the hour `/public` assets are cached.
pub const STYLESHEET_HREF: &str = concat!(
    "/public/css/billing-redesign.css?v=",
    env!("CARGO_PKG_VERSION")
);
pub const SCRIPT_SRC: &str = concat!(
    "/public/js/billing-redesign.js?v=",
    env!("CARGO_PKG_VERSION")
);

/// A matter the person can record time on, with their hourly rate there today.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryMatter {
    pub code: String,
    pub name: String,
    pub rate_cents: Option<i32>,
    /// Whether the signed-in person may type a rate on one entry here: only a principal of the matter's firm
    /// (Waleed, 2026-12-05).
    #[serde(default)]
    pub priceable: bool,
}

/// The firms where the signed-in person is a principal, so the entry forms offer a rate for one entry on their matters.
#[cfg(feature = "server")]
pub async fn principal_firms(actor: Option<uuid::Uuid>) -> std::collections::HashSet<uuid::Uuid> {
    match actor {
        Some(actor) => store::firm_principals::principal_firm_ids(actor)
            .await
            .unwrap_or_default(),
        None => std::collections::HashSet::new(),
    }
}

/// What the new-entry drawers need.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryForm {
    pub csrf: String,
    pub name: String,
    pub day: chrono::NaiveDate,
    /// Fresh request ids: the first for the single entry, the rest for the multiple rows.
    pub row_ids: Vec<uuid::Uuid>,
    pub matters: Vec<EntryMatter>,
    /// The page to return to after saving.
    pub return_to: String,
}

impl EntryForm {
    /// Whether the person may type a rate for one entry on any of these matters.
    #[must_use]
    pub fn priceable(&self) -> bool {
        self.matters.iter().any(|m| m.priceable)
    }
}

fn matter_options(form: &EntryForm) -> Element {
    rsx! {
        option { value: "", "Choose a matter" }
        for m in &form.matters {
            option { value: "{m.code}", "data-rate": m.rate_cents.map(|r| r.to_string()), "data-priceable": m.priceable.then_some("true"), selected: form.matters.len() == 1, "{m.name}" }
        }
    }
}

/// One row of the multiple-entry form (`bulkRow` in the prototype).
fn bulk_row(form: &EntryForm, i: usize, id: uuid::Uuid) -> Element {
    let n = i + 1;
    rsx! {
        div { class: "bulk-row", "data-i": "{i}", hidden: i >= 5,
            span { class: "bulk-n", "{n}" }
            input { r#type: "hidden", name: "request_id", value: "{id}" }
            input { class: "field", r#type: "date", name: "day", value: "{form.day}", max: "{form.day}", "aria-label": "Date, row {n}" }
            select { class: "field", name: "project", "aria-label": "Matter, row {n}", {matter_options(form)} }
            input { class: "field", name: "activity", list: "activity-list", placeholder: "Pick or type", maxlength: 40, "aria-label": "Activity, row {n}" }
            textarea { class: "field", name: "description", rows: 1, placeholder: "Description the client sees", maxlength: 2000, "aria-label": "Description, row {n}" }
            input { class: "field num", name: "hours", inputmode: "decimal", placeholder: "0.0", maxlength: 32, "aria-label": "Hours, row {n}" }
            label { class: "bulk-bill", title: "Billable",
                input { r#type: "hidden", name: "billable", value: "no" }
                input { r#type: "checkbox", name: "billable", value: "yes", checked: true, "aria-label": "Billable, row {n}" }
                span { "Bill" }
            }
            // Only a principal of the firm types a rate for one entry; everyone else's entries take the rate that applies.
            if form.priceable() {
                input { class: "field num bulk-rate", name: "rate", inputmode: "decimal", placeholder: "Rate", maxlength: 12, "aria-label": "Rate for this entry, row {n}" }
            }
            span { class: "bulk-amt num", "data-amt": "true" }
        }
    }
}

/// New time entry: opens the new-entry drawer, on Billing's own bar and on a matter's Billing tab alike.
pub fn new_entry_button() -> Element {
    rsx! {
        button { class: "btn primary new-btn", r#type: "button", "data-new-entry": "true", "+ New time entry " kbd { title: "Shortcut: press N", "aria-label": "Shortcut: N", "N" } }
    }
}

/// The new-entry drawers: Single (`openDrawer`) and Multiple (`openBulk`).
#[allow(
    clippy::too_many_lines,
    reason = "Both drawers mirror the prototype's markup field for field."
)]
pub fn drawers(form: &EntryForm) -> Element {
    let initials = crate::redesign::initials(&form.name);
    let single_id = form
        .row_ids
        .first()
        .copied()
        .unwrap_or_else(uuid::Uuid::nil);
    let mode = |on: &str| {
        rsx! {
            div { class: "seg mode-seg", role: "group", "aria-label": "Entry mode",
                button { r#type: "button", class: if on == "single" { "on" } else { "" }, "data-entry-mode": "single", "Single" }
                button { r#type: "button", class: if on == "multi" { "on" } else { "" }, "data-entry-mode": "multi", "Multiple" }
            }
        }
    };
    let action = crate::billing_dashboard::PATH;
    rsx! {
        datalist { id: "activity-list", for a in ACTIVITIES { option { value: a } } }
        div { class: "drawer", id: "entry-single", role: "dialog", "aria-modal": "true", "aria-label": "New time entry", hidden: true,
            div { class: "drawer-head",
                span { class: "avatar", "{initials}" }
                div { h2 { "New time entry" } div { class: "muted", style: "font-size:12.5px", "{form.name}" } }
                {mode("single")}
                button { class: "btn ghost x", r#type: "button", "data-close-drawer": "true", "aria-label": "Close", "×" }
            }
            form { class: "drawer-body", id: "entry-form", method: "post", action, autocomplete: "off",
                input { r#type: "hidden", name: "_csrf", value: "{form.csrf}" }
                input { r#type: "hidden", name: "return_to", value: "{form.return_to}" }
                input { r#type: "hidden", name: "request_id", value: "{single_id}" }
                div { label { class: "lbl", r#for: "f-matter", "Matter" }
                    select { class: "field", id: "f-matter", name: "project", required: true, {matter_options(form)} }
                }
                div { class: "row-2",
                    div { label { class: "lbl", r#for: "f-date", "Date" } input { class: "field", r#type: "date", id: "f-date", name: "day", value: "{form.day}", max: "{form.day}", required: true } }
                    div { label { class: "lbl", r#for: "f-activity", "Activity" } input { class: "field", id: "f-activity", name: "activity", list: "activity-list", placeholder: "Pick or type your own", maxlength: 40 } }
                }
                div { label { class: "lbl", r#for: "f-desc", "Description" }
                    textarea { class: "field", id: "f-desc", name: "description", placeholder: "What did you do? This is what the client sees on the invoice.", maxlength: 2000, required: true }
                }
                div {
                    label { class: "lbl", r#for: "f-hours", "Time (hours)" }
                    div { class: "hours-input", style: "max-width:240px",
                        button { r#type: "button", "data-step": "-1", "aria-label": "Less 0.1", "−" }
                        input { class: "field num", id: "f-hours", name: "hours", inputmode: "decimal", placeholder: "0.0", required: true, maxlength: 32 }
                        button { r#type: "button", "data-step": "1", "aria-label": "More 0.1", "+" }
                    }
                    div { class: "chips-row",
                        for t in [1, 2, 3, 5, 10, 15, 20] { button { r#type: "button", class: "chip", "data-hours": "{hours(t * 6)}", "{hours(t * 6)}" } }
                    }
                    div { class: "help", id: "hours-help", "Tenths of an hour (6 minutes). Type 1.2, 1:15 or 75m; partial tenths round up." }
                }
                div { style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap",
                    label { class: "toggle",
                        input { r#type: "hidden", name: "billable", value: "no" }
                        input { r#type: "checkbox", id: "f-bill", name: "billable", value: "yes", checked: true }
                        span { class: "track" }
                        "Billable"
                    }
                    span { class: "muted", id: "f-rate", style: "font-size:12.5px", "at your rate for this matter" }
                }
                if form.priceable() { div {
                    label { class: "lbl", r#for: "f-entry-rate", "Rate for this entry (optional)" }
                    div { style: "display:flex;align-items:center;gap:6px;max-width:240px",
                        span { class: "muted", "$" }
                        input { class: "field num", id: "f-entry-rate", style: "width:120px;flex:none", name: "rate", inputmode: "decimal", placeholder: "Matter rate", maxlength: 12 }
                        span { class: "muted", style: "white-space:nowrap", "/ hr" }
                    }
                    div { class: "help", "Leave blank to use the rate on this matter. As a principal of the firm, you can price one entry differently." }
                } }
                div { class: "calc",
                    div { div { class: "muted", "Amount" } div { class: "amt num", id: "f-amt", "$0.00" } }
                    div { class: "muted", id: "f-calc", style: "text-align:right" }
                }
            }
            div { class: "drawer-foot",
                span { class: "grow" }
                button { class: "btn", r#type: "button", "data-close-drawer": "true", "Cancel" }
                button { class: "btn primary", r#type: "submit", form: "entry-form", "Save entry" }
            }
        }
        div { class: if form.priceable() { "drawer bulk priced" } else { "drawer bulk" }, id: "entry-multi", role: "dialog", "aria-modal": "true", "aria-label": "New time entries", hidden: true,
            div { class: "drawer-head",
                span { class: "avatar", "{initials}" }
                div { h2 { "New time entries" } div { class: "muted", style: "font-size:12.5px", "{form.name} · each row is one entry" } }
                {mode("multi")}
                div { class: "seg", role: "group", "aria-label": "Rows",
                    button { r#type: "button", class: "on", "data-bulk-rows": "5", "5 rows" }
                    button { r#type: "button", "data-bulk-rows": "10", "10 rows" }
                }
                button { class: "btn ghost x", r#type: "button", "data-close-drawer": "true", "aria-label": "Close", "×" }
            }
            form { class: "drawer-body", id: "bulk-form", method: "post", action, autocomplete: "off",
                input { r#type: "hidden", name: "_csrf", value: "{form.csrf}" }
                input { r#type: "hidden", name: "return_to", value: "{form.return_to}" }
                div { class: "bulk-head",
                    span { "#" } span { "Date" } span { "Matter" } span { "Activity" } span { "Description" } span { "Hours" } span { "Billable" }
                    if form.priceable() { span { "Rate" } }
                    span { class: "r", "Amount" }
                }
                div { class: "bulk-rows",
                    for (i, id) in form.row_ids.iter().skip(1).take(10).enumerate() { {bulk_row(form, i, *id)} }
                }
                button { r#type: "button", class: "btn sm", "data-bulk-add": "true", "+ Add row" }
                div { class: "help", style: "margin-top:10px", "Tenths of an hour: 1.2, 1:15 or 75m; partial tenths round up. Blank rows are skipped. Each new row starts with the date above it." }
            }
            div { class: "drawer-foot",
                span { class: "bulk-total", id: "bulk-total" }
                span { class: "grow" }
                button { class: "btn", r#type: "button", "data-close-drawer": "true", "Cancel" }
                button { class: "btn primary", r#type: "submit", form: "bulk-form", id: "bulk-save", "Save all" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_and_hours_follow_the_prototype() {
        assert_eq!(hours(72), "1.2");
        assert_eq!(hours(0), "0.0");
        assert_eq!(dollars(2_548_000), "$25,480");
        assert_eq!(dollars_cents(39_000), "$390.00");
        assert_eq!(dollars_cents(-1_250), "−$12.50");
    }

    #[test]
    fn the_drawers_carry_each_matters_rate_and_the_return_page() {
        let form = EntryForm {
            csrf: "t".into(),
            name: "Waleed Amer".into(),
            day: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            row_ids: vec![uuid::Uuid::nil(); 11],
            matters: vec![
                EntryMatter {
                    code: "a".into(),
                    name: "Rated".into(),
                    rate_cents: Some(32_500),
                    priceable: false,
                },
                EntryMatter {
                    code: "b".into(),
                    name: "Unrated".into(),
                    rate_cents: None,
                    priceable: false,
                },
            ],
            return_to: "/app/lawyer/billing".into(),
        };
        let html = dioxus_ssr::render_element(drawers(&form));
        assert!(html.contains("data-rate=\"32500\""));
        assert!(html.contains("value=\"/app/lawyer/billing\""));
        assert!(html.contains("Amount"));
        assert_eq!(html.matches("class=\"bulk-row\"").count(), 10);
        // Only a principal of the firm types a rate for one entry (Waleed, 2026-12-05).
        assert!(
            !html.contains("f-entry-rate") && !html.contains("name=\"rate\""),
            "{html}"
        );
        let mut principal = form.clone();
        principal.matters[0].priceable = true;
        let html = dioxus_ssr::render_element(drawers(&principal));
        assert!(
            html.contains("id=\"f-entry-rate\""),
            "the Single tab's rate"
        );
        assert_eq!(
            html.matches("class=\"field num bulk-rate\"").count(),
            10,
            "a rate on every Multiple row"
        );
        assert!(html.contains("drawer bulk priced"));
        assert!(html.contains("data-priceable=\"true\""));
    }
}
