//! `navigator project invoice`: a matter's invoices from the CLI (LAW-506,
//! LAW-507). `create` composes a draft Stripe invoice the lawyer reviews;
//! nothing reaches the client until `send`. `record` and `payment` keep
//! money collected outside Stripe on the same ledger.
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use chrono::NaiveDate;
use clap::{Args, Subcommand, ValueEnum};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{legal_plans, remote};

#[derive(Subcommand)]
pub enum InvoiceCmd {
    /// Compose a draft Stripe invoice for review. It is not sent.
    Create(Box<DraftArgs>),
    /// List the matter's invoices.
    List,
    /// Show one invoice with its line items.
    Show { id: Uuid },
    /// Change an unsent draft's due date, memo, or line items. It keeps its ID and is not sent.
    Update(Box<UpdateArgs>),
    /// Finalize a reviewed draft and send it to the client.
    Send { id: Uuid },
    /// Delete a Stripe draft that was never sent. Its time and expenses return to unbilled.
    DeleteDraft { id: Uuid },
    /// Void a sent invoice.
    Void {
        id: Uuid,
        #[arg(long)]
        reason: String,
    },
    /// Mark a sent invoice uncollectible.
    Uncollectible {
        id: Uuid,
        #[arg(long)]
        reason: String,
    },
    /// List the receipts and payment UUIDs recorded against an invoice.
    Payments { id: Uuid },
    /// Record a payment received outside Stripe, in full or in part.
    Payment {
        id: Uuid,
        /// The amount, such as 250.00.
        #[arg(long)]
        amount: String,
        #[arg(long)]
        received_on: NaiveDate,
        #[arg(long, value_enum)]
        method: Method,
        /// The check number or wire reference.
        #[arg(long)]
        reference: Option<String>,
        #[arg(long)]
        reason: String,
    },
    /// Associate an approved time entry with an existing matter invoice.
    LinkTime { invoice: Uuid, entry: Uuid },
    /// Associate a confirmed expense with an existing matter invoice.
    LinkCost {
        invoice: Uuid,
        cost: Uuid,
        /// The one-based issued invoice line reported by the cost audit.
        #[arg(long, requires = "reason")]
        line: Option<usize>,
        /// Why the issued line already bills this expense.
        #[arg(long, requires = "line")]
        reason: Option<String>,
    },
    /// Approve an invoice replacement after confirming the original can no longer collect.
    ApproveReplacement {
        id: Uuid,
        #[arg(long)]
        original_inactive: bool,
    },
    /// Register an invoice issued directly in Stripe for matter reconciliation.
    ImportStripe {
        external_id: String,
        #[arg(long, value_enum, default_value_t = Account::Trust)]
        account: Account,
    },
    /// Attach a client-shared invoice PDF to an issued non-Stripe invoice.
    AttachPdf {
        invoice_id: Uuid,
        document_id: Uuid,
        /// The number printed on the invoice.
        #[arg(long)]
        invoice_number: String,
        /// The total printed on the invoice.
        #[arg(long)]
        amount: String,
        /// The currency printed on the invoice.
        #[arg(long)]
        currency: String,
    },
    /// Record an invoice collected outside Stripe.
    Record {
        #[arg(long, value_enum)]
        method: Method,
        /// The check number, wire reference, or receipt number.
        #[arg(long)]
        external_id: String,
        #[arg(long)]
        amount: String,
        #[arg(long)]
        issued_on: NaiveDate,
        /// Whether the money is already in.
        #[arg(long)]
        paid: bool,
        #[arg(long)]
        memo: Option<String>,
    },
}

#[derive(Args)]
pub struct DraftArgs {
    /// A line as `<description>=<price>`, or `<description>=<price>x<quantity>`. Repeat it.
    #[arg(long = "line", required = true)]
    lines: Vec<String>,
    /// Discount one line: `<line number>:<10% or 25.00>:<reason>`.
    #[arg(long)]
    line_discount: Vec<String>,
    /// Write a line off to $0, showing its value and the waiver: `<line number>:<reason>`.
    #[arg(long)]
    write_off: Vec<String>,
    /// Discount the invoice: `10%` or `25.00`. Needs --discount-reason.
    #[arg(long, requires = "discount_reason")]
    discount: Option<String>,
    #[arg(long, requires = "discount")]
    discount_reason: Option<String>,
    /// A Stripe promotion code, such as a marketing-agreement discount.
    #[arg(long)]
    coupon: Option<String>,
    /// Apply unused funds from a payment or a cleared trust transfer.
    #[arg(long, requires = "credit_reason")]
    credit: Option<String>,
    #[arg(long, requires = "credit")]
    credit_reason: Option<String>,
    /// Navigator payment UUID that funds the credit.
    #[arg(long, requires = "credit", conflicts_with = "credit_transfer")]
    credit_payment: Option<Uuid>,
    /// Firm Journal Entry UUID for a cleared trust transfer.
    #[arg(long, requires = "credit")]
    credit_transfer: Option<Uuid>,
    #[arg(long, value_enum, default_value_t = Terms::OnReceipt, conflicts_with = "due_on")]
    terms: Terms,
    /// Replace an issued invoice on this matter using its existing payments.
    #[arg(long, conflicts_with_all = ["credit", "coupon", "advance"])]
    replaces_invoice: Option<Uuid>,
    /// A due date (YYYY-MM-DD) in place of --terms.
    #[arg(long)]
    due_on: Option<NaiveDate>,
    /// The memo the client sees.
    #[arg(long)]
    memo: Option<String>,
    /// A retainer or deposit: unearned money, which always collects into trust.
    #[arg(long)]
    advance: bool,
    /// Where the payment lands. Unset, every invoice collects into the matter's state IOLTA; `operating` is the
    /// exception for earned work, never an --advance.
    #[arg(long, value_enum)]
    account: Option<Account>,
    /// Why this invoice collects into Operating, kept with the approval; defaults to earned work.
    #[arg(long)]
    reason: Option<String>,
    /// Let the client also pay by card. Goes with `--account operating`; an IOLTA invoice is paid by ACH only.
    #[arg(long, requires = "account")]
    allow_card: bool,
    /// A stable id for this request. Repeating it returns the first draft.
    #[arg(long)]
    request_id: Option<Uuid>,
}

#[derive(Args)]
pub struct UpdateArgs {
    id: Uuid,
    /// Replace every line: `<description>=<price>`, or `<description>=<price>x<quantity>`. Repeat it.
    #[arg(long = "line")]
    lines: Vec<String>,
    /// Discount one new line: `<line number>:<10% or 25.00>:<reason>`.
    #[arg(long, requires = "lines")]
    line_discount: Vec<String>,
    /// Write a new line off to $0, showing its value and the waiver: `<line number>:<reason>`.
    #[arg(long, requires = "lines")]
    write_off: Vec<String>,
    /// Discount the new lines: `10%` or `25.00`. Needs --discount-reason.
    #[arg(long, requires_all = ["discount_reason", "lines"])]
    discount: Option<String>,
    #[arg(long, requires = "discount")]
    discount_reason: Option<String>,
    /// New terms, counted from today.
    #[arg(long, value_enum, conflicts_with = "due_on")]
    terms: Option<Terms>,
    /// A new due date (YYYY-MM-DD).
    #[arg(long)]
    due_on: Option<NaiveDate>,
    /// The memo the client sees. An empty memo clears it.
    #[arg(long)]
    memo: Option<String>,
}

impl UpdateArgs {
    fn path(&self) -> String {
        format!("invoices/{}/update", self.id)
    }

    /// The edit request body: only what the lawyer named.
    fn edit(&self) -> Result<Value> {
        let mut body = json!({});
        if !self.lines.is_empty() {
            body["lines"] = json!(items(&self.lines, &self.line_discount, &self.write_off)?);
        }
        if let Some((amount, why)) = self
            .discount
            .as_deref()
            .zip(self.discount_reason.as_deref())
        {
            body["discount"] = discount(amount, why)?;
        }
        if let Some(terms) = self.terms {
            body["terms"] = json!(terms.as_str());
        }
        if let Some(due) = self.due_on {
            body["due_on"] = json!(due);
        }
        if let Some(memo) = &self.memo {
            body["memo"] = json!(memo);
        }
        Ok(body)
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Terms {
    OnReceipt,
    #[value(name = "net-15")]
    Net15,
    #[value(name = "net-30")]
    Net30,
}

impl Terms {
    const fn as_str(self) -> &'static str {
        match self {
            Self::OnReceipt => "on_receipt",
            Self::Net15 => "net_15",
            Self::Net30 => "net_30",
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Account {
    Trust,
    Operating,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Method {
    InPerson,
    Check,
    Wire,
    Other,
}

impl Method {
    const fn as_str(self) -> &'static str {
        match self {
            Self::InPerson => "in_person",
            Self::Check => "check",
            Self::Wire => "wire",
            Self::Other => "other",
        }
    }
}

/// Dollars as typed (`1,500`, `$25.50`) in cents.
fn cents(text: &str) -> Result<i64> {
    let cleaned: String = text
        .trim()
        .trim_start_matches('$')
        .chars()
        .filter(|c| *c != ',')
        .collect();
    let (whole, fraction) = cleaned.split_once('.').unwrap_or((&cleaned, ""));
    let valid = !whole.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.len() <= 2
        && fraction.bytes().all(|b| b.is_ascii_digit());
    if !valid {
        return Err(anyhow!("`{text}` is not an amount like 25.00"));
    }
    let whole: i64 = whole.parse().context("amount too large")?;
    let fraction: i64 = format!("{fraction:0<2}").parse().unwrap_or(0);
    whole
        .checked_mul(100)
        .and_then(|value| value.checked_add(fraction))
        .ok_or_else(|| anyhow!("amount too large"))
}

/// `10%` (basis points) or a dollar amount.
fn discount(text: &str, reason: &str) -> Result<Value> {
    Ok(match text.trim().strip_suffix('%') {
        Some(percent) => {
            let bps = cents(percent).context("a percent like 10% or 12.5%")?;
            json!({ "percent_bps": bps, "reason": reason })
        }
        None => json!({ "amount_cents": cents(text)?, "reason": reason }),
    })
}

fn line(text: &str) -> Result<Value> {
    let (description, price) = text
        .rsplit_once('=')
        .ok_or_else(|| anyhow!("a line is `<description>=<price>`, got `{text}`"))?;
    let (price, quantity) = match price.split_once('x') {
        Some((price, quantity)) => (price, quantity.trim().parse::<u32>().context("quantity")?),
        None => (price, 1),
    };
    Ok(json!({
        "description": description.trim(), "quantity": quantity, "unit_amount_cents": cents(price)?,
    }))
}

/// The 0-based index of the 1-based line a `--line-discount` or
/// `--write-off` names, and the rest of the flag.
fn numbered(text: &str, count: usize) -> Result<(usize, &str)> {
    let (number, rest) = text
        .split_once(':')
        .ok_or_else(|| anyhow!("name the line number first, like `2:...`"))?;
    let number: usize = number.trim().parse().context("a line number")?;
    if number == 0 || number > count {
        return Err(anyhow!(
            "there is no line {number}; the invoice has {count}"
        ));
    }
    Ok((number - 1, rest))
}

/// The lines of a draft with their discounts and write-offs applied.
fn items(lines: &[String], line_discount: &[String], write_off: &[String]) -> Result<Vec<Value>> {
    let mut items = lines
        .iter()
        .map(|text| line(text))
        .collect::<Result<Vec<_>>>()?;
    for text in line_discount {
        let (index, rest) = numbered(text, items.len())?;
        let (amount, why) = rest
            .split_once(':')
            .ok_or_else(|| anyhow!("a line discount is `<line>:<10% or 25.00>:<reason>`"))?;
        items[index]["discount"] = discount(amount, why)?;
    }
    for text in write_off {
        let (index, why) = numbered(text, items.len())?;
        items[index]["discount"] = json!({ "percent_bps": 10_000, "reason": why });
    }
    Ok(items)
}

impl DraftArgs {
    /// The draft request body: lines with their discounts and write-offs,
    /// terms, and the destination.
    fn draft(&self) -> Result<Value> {
        let Self {
            lines,
            line_discount,
            write_off,
            discount: whole,
            discount_reason,
            coupon,
            credit,
            credit_reason,
            credit_payment,
            credit_transfer,
            replaces_invoice,
            terms,
            due_on,
            memo,
            advance,
            account,
            reason,
            allow_card,
            request_id,
        } = self;
        let items = items(lines, line_discount, write_off)?;
        if reason.is_some() && (*advance || matches!(account, Some(Account::Trust))) {
            return Err(anyhow!("--reason goes with an Operating invoice"));
        }
        if *allow_card && !matches!(account, Some(Account::Operating)) {
            return Err(anyhow!(
                "an IOLTA invoice is paid by ACH only; --allow-card goes with --account operating"
            ));
        }
        let credit = credit
            .as_deref()
            .zip(credit_reason.as_deref())
            .map(|(amount, why)| {
                let mut value = json!({ "amount_cents": cents(amount)?, "reason": why });
                match (credit_payment, credit_transfer) {
                    (Some(id), None) => value["payment_id"] = json!(id),
                    (None, Some(id)) => value["transfer_entry_id"] = json!(id),
                    _ => anyhow::bail!("a credit needs one payment or cleared trust transfer"),
                }
                Ok(value)
            })
            .transpose()?;
        let mut body = json!({
                "request_id": request_id.unwrap_or_else(Uuid::now_v7),
                "lines": items,
                "terms": terms.as_str(),
                "due_on": due_on,
                "memo": memo,
                "discount": whole.as_deref().zip(discount_reason.as_deref()).map(|(amount, why)| discount(amount, why)).transpose()?,
                "coupon": coupon,
                "credit": credit,
                "advance": advance,
                "replaces_invoice_id": replaces_invoice,
                "account": account.map(|account| if matches!(account, Account::Operating) { "operating" } else { "trust" }),
                "operating_reason": reason,
        });
        if *allow_card {
            body["allow_card"] = json!(true);
        }
        Ok(body)
    }
}

fn cost_link_body(invoice: Uuid, line: Option<usize>, reason: Option<&str>) -> Value {
    match line.zip(reason) {
        Some((line, reason)) => {
            json!({ "matter_invoice_id": invoice, "line": line, "reason": reason })
        }
        None => json!({ "matter_invoice_id": invoice }),
    }
}

fn invoice_action(id: Uuid, action: &str) -> (reqwest::Method, String, Option<Value>) {
    (
        reqwest::Method::POST,
        format!("invoices/{id}/{action}"),
        None,
    )
}

impl InvoiceCmd {
    fn request(&self) -> Result<(reqwest::Method, String, Option<Value>)> {
        use reqwest::Method as Http;
        Ok(match self {
            Self::Create(draft) => (Http::POST, "invoices/drafts".into(), Some(draft.draft()?)),
            Self::List => (Http::GET, "invoices".into(), None),
            Self::Show { id } => (Http::GET, format!("invoices/{id}"), None),
            Self::Update(edit) => (Http::POST, edit.path(), Some(edit.edit()?)),
            Self::Send { id } => invoice_action(*id, "send"),
            Self::DeleteDraft { id } => invoice_action(*id, "delete-draft"),
            Self::Void { id, reason } => (
                Http::POST,
                format!("invoices/{id}/void"),
                Some(json!({ "reason": reason })),
            ),
            Self::Uncollectible { id, reason } => (
                Http::POST,
                format!("invoices/{id}/uncollectible"),
                Some(json!({ "reason": reason })),
            ),
            Self::Payments { id } => (Http::GET, format!("invoices/{id}/payments"), None),
            Self::Payment {
                id,
                amount,
                received_on,
                method,
                reference,
                reason,
            } => (
                Http::POST,
                format!("invoices/{id}/payments"),
                Some(json!({
                    "amount_cents": cents(amount)?, "received_on": received_on,
                    "source": method.as_str(), "external_id": reference, "reason": reason,
                })),
            ),
            Self::LinkTime { invoice, entry } => (
                Http::POST,
                format!("time-entries/{entry}/invoice"),
                Some(json!({ "matter_invoice_id": invoice })),
            ),
            Self::LinkCost {
                invoice,
                cost,
                line,
                reason,
            } => (
                Http::POST,
                format!("costs/{cost}/invoice"),
                Some(cost_link_body(*invoice, *line, reason.as_deref())),
            ),
            Self::ApproveReplacement {
                id,
                original_inactive,
            } => (
                Http::POST,
                format!("invoices/{id}/replacement"),
                Some(json!({ "original_inactive": original_inactive })),
            ),
            Self::ImportStripe {
                external_id,
                account,
            } => (
                Http::POST,
                "invoices/stripe-records".into(),
                Some(
                    json!({"external_id": external_id, "operating": matches!(account, Account::Operating)}),
                ),
            ),
            Self::AttachPdf {
                invoice_id,
                document_id,
                invoice_number,
                amount,
                currency,
            } => (
                Http::POST,
                format!("invoices/{invoice_id}/pdf"),
                Some(json!({
                    "document_id": document_id, "invoice_number": invoice_number,
                    "amount_cents": cents(amount)?, "currency": currency.to_ascii_uppercase(),
                })),
            ),
            Self::Record {
                method,
                external_id,
                amount,
                issued_on,
                paid,
                memo,
            } => (
                Http::POST,
                "invoices/records".into(),
                Some(json!({
                    "source": method.as_str(), "external_id": external_id,
                    "amount_cents": cents(amount)?, "issued_on": issued_on,
                    "status": if *paid { "paid" } else { "sent" }, "memo": memo,
                    "client_visible": true,
                })),
            ),
        })
    }
}

/// Run one `navigator project invoice` verb against the Project's site.
pub async fn run(
    host: Option<&str>,
    project: Option<&str>,
    json: bool,
    action: InvoiceCmd,
) -> ExitCode {
    let result = async {
        let (route, token, _) = legal_plans::project_route(host, project).await?;
        let value = send(&route, &token, &action).await?;
        Ok(if json {
            serde_json::to_string_pretty(&value)?
        } else if matches!(action, InvoiceCmd::Payments { .. }) {
            render_payments(&value)?
        } else if matches!(
            action,
            InvoiceCmd::LinkTime { .. } | InvoiceCmd::LinkCost { .. }
        ) {
            format!(
                "Linked {} to the invoice.",
                value["id"].as_str().context("missing linked item id")?
            )
        } else {
            render(&value)
        })
    }
    .await;
    crate::billing::finish("project invoice", result)
}

async fn send(route: &str, token: &str, action: &InvoiceCmd) -> Result<Value> {
    let (method, path, body) = action.request()?;
    let client = remote::authenticated_client_builder(route)?.build()?;
    let mut request = client
        .request(method, format!("{route}/{path}"))
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(90));
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = remote::send(request)
        .await
        .context("send the invoice request")?;
    let status = response.status();
    let text = response.text().await.context("read the invoice response")?;
    if !status.is_success() {
        let reason = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|body| {
                let code = body["error"].as_str();
                code.filter(|error| {
                    !matches!(
                        *error,
                        "invoice_generation_refused" | "project_cost_command_refused"
                    )
                })
                .or_else(|| body["reason"].as_str())
                .or(code)
                .map(str::to_owned)
            })
            .unwrap_or(text);
        return Err(anyhow!("refused ({status}): {reason}"));
    }
    serde_json::from_str(&text).context("parse the invoice response")
}

fn dollars(cents: &Value) -> String {
    let cents = cents.as_i64().unwrap_or_default();
    let sign = if cents < 0 { "-" } else { "" };
    format!("{sign}${}.{:02}", cents.abs() / 100, cents.abs() % 100)
}

fn invoice_line(invoice: &Value) -> String {
    let paid = invoice["amount_paid_cents"].as_i64().unwrap_or_default();
    let amount = invoice["amount_cents"].as_i64().unwrap_or_default();
    format!(
        "{} · {} · {} · {} · balance {} · {} {}\n",
        invoice["id"].as_str().unwrap_or_default(),
        invoice["status"].as_str().unwrap_or_default(),
        invoice["source"].as_str().unwrap_or_default(),
        dollars(&invoice["amount_cents"]),
        dollars(&json!((amount - paid).max(0))),
        invoice["destination"].as_str().unwrap_or("recorded"),
        invoice["external_id"].as_str().unwrap_or_default(),
    )
}

fn render_payments(value: &Value) -> Result<String> {
    let payments = value.as_array().context("missing invoice payments")?;
    if payments.is_empty() {
        return Ok("No payments recorded\n".to_owned());
    }

    let mut text = String::new();
    for payment in payments {
        text.extend([format!(
            "{}  {}  {}  {}\n",
            payment["id"].as_str().context("missing payment ID")?,
            payment["received_on"].as_str().unwrap_or_default(),
            dollars(&payment["amount_cents"]),
            payment["source"].as_str().unwrap_or_default(),
        )]);
    }
    Ok(text)
}

fn render(value: &Value) -> String {
    if let Some(rows) = value.as_array() {
        if rows.is_empty() {
            return "No invoices\n".to_owned();
        }
        return rows.iter().map(invoice_line).collect();
    }
    let invoice = value.get("invoice").unwrap_or(value);
    let mut text = invoice_line(invoice);
    for line in value["line_items"].as_array().into_iter().flatten() {
        text.extend([format!(
            "  {:>12}  {}\n",
            dollars(&line["unit_amount_cents"]),
            line["description"].as_str().unwrap_or_default()
        )]);
    }
    if let Some(coupon) = value["coupon"].as_str() {
        text.extend(["  coupon ", coupon, ", applied by Stripe\n"]);
    }
    if value["allow_card"] == true {
        text.push_str("  payable by ACH or card\n");
    }
    if let Some(preview) = value.get("replacement") {
        text.extend([format!(
            "  Original total  {}  |  Payments carried  {}  |  Replacement due  {}\n",
            dollars(&preview["original_total_cents"]),
            dollars(&preview["carried_cents"]),
            dollars(&preview["replacement_due_cents"]),
        )]);
        text.push_str(
            "Review the replacement, then approve it with `invoice approve-replacement`.\n",
        );
    } else if invoice["status"] == "draft" {
        text.push_str("Draft only: review it, then `navigator project invoice send <id>`.\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Invoice {
        #[command(subcommand)]
        action: InvoiceCmd,
    }

    fn body(args: &[&str]) -> Result<Value> {
        let action =
            Invoice::try_parse_from(std::iter::once("invoice").chain(args.iter().copied()))
                .unwrap()
                .action;
        Ok(action.request()?.2.unwrap())
    }

    #[test]
    fn payment_lookup_is_read_only_and_reports_the_receipt_id() {
        let id = Uuid::nil();
        let (method, path, body) = (InvoiceCmd::Payments { id }).request().unwrap();
        assert_eq!(method, reqwest::Method::GET);
        assert_eq!(path, format!("invoices/{id}/payments"));
        assert!(body.is_none());
        let output = render_payments(&json!([{
            "id": id, "received_on": "2026-11-29", "amount_cents": 2500, "source": "check"
        }]))
        .unwrap();
        assert!(output.contains(&id.to_string()));
        assert!(output.contains("$25.00"));
    }

    #[test]
    fn link_work_to_existing_invoice() {
        let invoice = Uuid::from_u128(1);
        let item = Uuid::from_u128(2);
        for (verb, collection) in [("link-time", "time-entries"), ("link-cost", "costs")] {
            let action =
                Invoice::try_parse_from(["invoice", verb, &invoice.to_string(), &item.to_string()])
                    .unwrap()
                    .action;
            let (method, path, body) = action.request().unwrap();
            assert_eq!(method, reqwest::Method::POST);
            assert_eq!(path, format!("{collection}/{item}/invoice"));
            assert_eq!(body, Some(json!({"matter_invoice_id": invoice})));
        }
    }

    #[test]
    fn update_sends_only_what_it_names_and_show_reads_one_invoice() {
        let id = Uuid::from_u128(7);
        let text = id.to_string();
        let (method, path, none) = (InvoiceCmd::Show { id }).request().unwrap();
        assert_eq!(method, reqwest::Method::GET);
        assert_eq!(path, format!("invoices/{id}"));
        assert!(none.is_none());

        let action =
            Invoice::try_parse_from(["invoice", "update", &text, "--due-on", "2027-01-15"])
                .unwrap()
                .action;
        let (method, path, due) = action.request().unwrap();
        assert_eq!(method, reqwest::Method::POST);
        assert_eq!(path, format!("invoices/{id}/update"));
        assert_eq!(due, Some(json!({"due_on": "2027-01-15"})));

        let edit = body(&[
            "update",
            &text,
            "--terms",
            "net-15",
            "--memo",
            "",
            "--line",
            "Consultation=250x2",
            "--line",
            "Filing fee=40",
            "--line-discount",
            "1:10%:Returning client",
            "--write-off",
            "2:Courtesy",
            "--discount",
            "25",
            "--discount-reason",
            "Referral",
        ])
        .unwrap();
        assert_eq!(edit["terms"], "net_15");
        assert_eq!(edit["memo"], "");
        assert_eq!(edit["lines"][0]["quantity"], 2);
        assert_eq!(edit["lines"][0]["discount"]["percent_bps"], 1_000);
        assert_eq!(edit["lines"][1]["discount"]["percent_bps"], 10_000);
        assert_eq!(
            edit["discount"],
            json!({"amount_cents": 2_500, "reason": "Referral"})
        );

        // A discount needs lines to discount, and terms replace a due date.
        for refused in [
            vec!["invoice", "update", &text, "--write-off", "1:Courtesy"],
            vec![
                "invoice",
                "update",
                &text,
                "--discount",
                "25",
                "--discount-reason",
                "Referral",
            ],
            vec![
                "invoice",
                "update",
                &text,
                "--terms",
                "net-30",
                "--due-on",
                "2027-01-15",
            ],
        ] {
            assert!(Invoice::try_parse_from(refused).is_err());
        }
        // The answer lists the edited draft's lines.
        let shown = render(&json!({
            "id": id, "status": "draft", "source": "stripe", "amount_cents": 54_000,
            "amount_paid_cents": 0, "destination": "trust", "external_id": "in_synthetic",
            "line_items": [{"description": "Consultation (2 × $250.00)", "unit_amount_cents": 50_000}]
        }));
        assert!(shown.contains("Consultation (2 × $250.00)"));
        assert!(shown.contains("Draft only"));
    }

    #[test]
    fn amounts_parse_as_typed() {
        assert_eq!(cents("1,500").unwrap(), 150_000);
        assert_eq!(cents("$25.5").unwrap(), 2550);
        assert_eq!(cents("0.07").unwrap(), 7);
        assert!(cents("12.345").is_err());
        assert!(cents("-5").is_err());
    }

    #[test]
    fn create_carries_lines_discounts_write_offs_and_credits() {
        let sent = body(&[
            "create",
            "--line",
            "Retainer=1,500",
            "--line",
            "Prep=50x2",
            "--line",
            "Call=200",
            "--line-discount",
            "2:10%:Returning client",
            "--write-off",
            "3:Courtesy",
            "--discount",
            "25",
            "--discount-reason",
            "Referral",
            "--credit",
            "100",
            "--credit-reason",
            "Deposit",
            "--credit-payment",
            "00000000-0000-4000-8000-000000000001",
            "--terms",
            "net-30",
            "--coupon",
            "SPRING",
        ])
        .unwrap();
        assert_eq!(
            sent["lines"][0],
            json!({"description": "Retainer", "quantity": 1, "unit_amount_cents": 150_000})
        );
        assert_eq!(sent["lines"][1]["quantity"], 2);
        assert_eq!(
            sent["lines"][1]["discount"],
            json!({"percent_bps": 1000, "reason": "Returning client"})
        );
        assert_eq!(
            sent["lines"][2]["discount"],
            json!({"percent_bps": 10_000, "reason": "Courtesy"})
        );
        assert_eq!(
            sent["discount"],
            json!({"amount_cents": 2500, "reason": "Referral"})
        );
        assert_eq!(
            sent["credit"],
            json!({
                "amount_cents": 10_000,
                "reason": "Deposit",
                "payment_id": "00000000-0000-4000-8000-000000000001",
            })
        );
        assert_eq!(
            (sent["terms"].as_str(), sent["account"].as_str()),
            (Some("net_30"), None)
        );
        assert!(body(&["create", "--line", "A=1", "--write-off", "2:x"]).is_err());
        // An explicit Operating exception with no reason takes the server's default reason.
        let earned = body(&["create", "--line", "A=1", "--account", "operating"]).unwrap();
        assert!(earned["operating_reason"].is_null());
        assert!(body(&[
            "create",
            "--line",
            "A=1",
            "--account",
            "trust",
            "--reason",
            "x"
        ])
        .is_err());
        let operating = body(&[
            "create",
            "--line",
            "A=1",
            "--account",
            "operating",
            "--reason",
            "Earned",
        ])
        .unwrap();
        assert_eq!(operating["operating_reason"], "Earned");
    }

    /// Only an Operating invoice may take a card; ACH only is the default and goes unsaid.
    #[test]
    fn a_card_is_offered_only_on_an_operating_invoice() {
        let plain = body(&["create", "--line", "A=1", "--account", "operating"]).unwrap();
        assert!(plain.get("allow_card").is_none());
        let card = [
            "create",
            "--line",
            "A=1",
            "--allow-card",
            "--account",
            "operating",
        ];
        assert_eq!(body(&card).unwrap()["allow_card"], true);
        let refused = body(&[
            "create",
            "--line",
            "A=1",
            "--allow-card",
            "--account",
            "trust",
        ]);
        assert!(refused
            .unwrap_err()
            .to_string()
            .contains("paid by ACH only"));
    }

    fn draft_args(lines: &[&str]) -> DraftArgs {
        DraftArgs {
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            line_discount: Vec::new(),
            write_off: Vec::new(),
            discount: None,
            discount_reason: None,
            coupon: None,
            credit: None,
            credit_reason: None,
            credit_payment: None,
            credit_transfer: None,
            terms: Terms::OnReceipt,
            replaces_invoice: None,
            due_on: None,
            memo: None,
            advance: false,
            account: None,
            reason: None,
            allow_card: false,
            request_id: None,
        }
    }

    #[test]
    fn amounts_lines_and_discounts_name_the_problem() {
        assert_eq!(cents("1.").unwrap(), 100);
        for text in ["", "$", ".50", "12.3a", "no"] {
            let error = cents(text).unwrap_err();
            assert!(
                error.to_string().contains("is not an amount like 25.00"),
                "{text}: {error}"
            );
        }
        let overflow = cents("92233720368547759").unwrap_err();
        assert!(
            overflow.to_string().contains("amount too large"),
            "{overflow}"
        );

        assert_eq!(
            discount("10%", "Courtesy").unwrap(),
            json!({"percent_bps": 1000, "reason": "Courtesy"})
        );
        assert!(discount("no%", "Courtesy").is_err());
        assert!(line("Retainer")
            .unwrap_err()
            .to_string()
            .contains("a line is"));
        assert!(line("Call=20xmany")
            .unwrap_err()
            .to_string()
            .contains("quantity"));
        assert!(numbered("line:why", 1)
            .unwrap_err()
            .to_string()
            .contains("a line number"));
        let missing = numbered("0:why", 1).unwrap_err();
        assert!(
            missing.to_string().contains("there is no line 0"),
            "{missing}"
        );

        let mut percent = draft_args(&["Retainer=25"]);
        percent.discount = Some("12.5%".into());
        percent.discount_reason = Some("Referral".into());
        percent.terms = Terms::Net15;
        percent.due_on = Some("2026-12-01".parse().unwrap());
        percent.memo = Some("Review".into());
        percent.advance = true;
        percent.request_id = Some(Uuid::from_u128(9));
        percent.replaces_invoice = Some(Uuid::from_u128(8));
        percent.line_discount = vec!["1:25.00:Referral".into()];
        let sent = percent.draft().unwrap();
        assert_eq!(sent["discount"]["percent_bps"], 1250);
        assert_eq!(sent["lines"][0]["discount"]["amount_cents"], 2500);
        assert_eq!(sent["terms"], "net_15");
        assert_eq!(sent["due_on"], "2026-12-01");
        assert_eq!(sent["memo"], "Review");
        assert!(sent["advance"].as_bool().unwrap());
        assert_eq!(sent["request_id"], json!(Uuid::from_u128(9)));
        assert_eq!(sent["replaces_invoice_id"], json!(Uuid::from_u128(8)));
        assert!(sent["account"].is_null());

        let mut transfer = draft_args(&["Retainer=25"]);
        transfer.credit = Some("10".into());
        transfer.credit_reason = Some("Trust".into());
        transfer.credit_transfer = Some(Uuid::from_u128(4));
        assert_eq!(
            transfer.draft().unwrap()["credit"]["transfer_entry_id"],
            json!(Uuid::from_u128(4))
        );
        transfer.credit_transfer = None;
        let credit = transfer.draft().unwrap_err();
        assert!(
            credit
                .to_string()
                .contains("a credit needs one payment or cleared trust transfer"),
            "{credit}"
        );
        transfer.credit_payment = Some(Uuid::from_u128(4));
        transfer.credit_transfer = Some(Uuid::from_u128(5));
        assert!(transfer.draft().is_err());

        let mut discount_shape = draft_args(&["Retainer=25"]);
        discount_shape.line_discount = vec!["1:10".into()];
        let shape = discount_shape.draft().unwrap_err();
        assert!(
            shape
                .to_string()
                .contains("a line discount is `<line>:<10% or 25.00>:<reason>`"),
            "{shape}"
        );
        let mut reasoned = draft_args(&["Retainer=25"]);
        reasoned.reason = Some("Earned".into());
        reasoned.advance = true;
        let paired = reasoned.draft().unwrap_err();
        assert!(
            paired
                .to_string()
                .contains("--reason goes with an Operating invoice"),
            "{paired}"
        );
    }

    #[test]
    fn every_invoice_verb_names_its_route() {
        let id = Uuid::from_u128(1);
        let entry = Uuid::from_u128(2);
        let (method, path, body) = InvoiceCmd::List.request().unwrap();
        assert_eq!(
            (method, path.as_str(), body.is_none()),
            (reqwest::Method::GET, "invoices", true)
        );
        let (method, path, body) = (InvoiceCmd::Send { id }).request().unwrap();
        assert_eq!(method, reqwest::Method::POST);
        assert_eq!(path, format!("invoices/{id}/send"));
        assert_eq!(body, None);
        let (method, path, body) = (InvoiceCmd::DeleteDraft { id }).request().unwrap();
        assert_eq!(method, reqwest::Method::POST);
        assert_eq!(path, format!("invoices/{id}/delete-draft"));
        assert_eq!(body, None);
        let (_method, path, body) = (InvoiceCmd::Void {
            id,
            reason: "Duplicate".into(),
        })
        .request()
        .unwrap();
        assert_eq!(path, format!("invoices/{id}/void"));
        assert_eq!(body.unwrap()["reason"], "Duplicate");
        let (_method, path, body) = (InvoiceCmd::Uncollectible {
            id,
            reason: "Closed".into(),
        })
        .request()
        .unwrap();
        assert_eq!(path, format!("invoices/{id}/uncollectible"));
        assert_eq!(body.unwrap()["reason"], "Closed");
        let (method, path, body) = (InvoiceCmd::LinkCost {
            invoice: id,
            cost: entry,
            line: Some(2),
            reason: Some("This bill already included the expense.".to_string()),
        })
        .request()
        .unwrap();
        assert_eq!(method, reqwest::Method::POST);
        assert_eq!(path, format!("costs/{entry}/invoice"));
        assert_eq!(
            body.unwrap(),
            json!({
                "matter_invoice_id": id,
                "line": 2,
                "reason": "This bill already included the expense.",
            })
        );
    }

    #[test]
    fn payment_record_and_import_name_the_ledger_fields() {
        let id = Uuid::from_u128(1);
        for (source, method) in [
            ("in_person", Method::InPerson),
            ("check", Method::Check),
            ("wire", Method::Wire),
            ("other", Method::Other),
        ] {
            let (_method, path, body) = (InvoiceCmd::Payment {
                id,
                amount: "25.00".into(),
                received_on: "2026-11-29".parse().unwrap(),
                method,
                reference: Some("1001".into()),
                reason: "Received".into(),
            })
            .request()
            .unwrap();
            assert_eq!(path, format!("invoices/{id}/payments"));
            let body = body.unwrap();
            assert_eq!(body["source"], source);
            assert_eq!(body["amount_cents"], 2500);
            assert_eq!(body["external_id"], "1001");
        }
        let (_method, _path, body) = (InvoiceCmd::Payment {
            id,
            amount: "1".into(),
            received_on: "2026-11-29".parse().unwrap(),
            method: Method::Check,
            reference: None,
            reason: "Received".into(),
        })
        .request()
        .unwrap();
        assert!(body.unwrap()["external_id"].is_null());
        let (_method, path, body) = (InvoiceCmd::ApproveReplacement {
            id,
            original_inactive: false,
        })
        .request()
        .unwrap();
        assert_eq!(path, format!("invoices/{id}/replacement"));
        assert!(!body.unwrap()["original_inactive"].as_bool().unwrap());
        for (account, operating) in [(Account::Trust, false), (Account::Operating, true)] {
            let (_method, path, body) = (InvoiceCmd::ImportStripe {
                external_id: "in_1".into(),
                account,
            })
            .request()
            .unwrap();
            assert_eq!(path, "invoices/stripe-records");
            assert_eq!(body.unwrap()["operating"], operating);
        }
        for (paid, status) in [(true, "paid"), (false, "sent")] {
            let (_method, path, body) = (InvoiceCmd::Record {
                method: Method::Wire,
                external_id: "wire-1".into(),
                amount: "10".into(),
                issued_on: "2026-11-01".parse().unwrap(),
                paid,
                memo: None,
            })
            .request()
            .unwrap();
            assert_eq!(path, "invoices/records");
            let body = body.unwrap();
            assert_eq!(body["status"], status);
            assert_eq!(body["source"], "wire");
            assert!(body["memo"].is_null());
        }
        assert!((InvoiceCmd::Payment {
            id,
            amount: "nope".into(),
            received_on: "2026-11-29".parse().unwrap(),
            method: Method::Other,
            reference: None,
            reason: "Received".into(),
        })
        .request()
        .is_err());
    }

    #[test]
    fn invoice_text_names_balances_payments_and_the_draft() {
        let empty = render(&json!([]));
        assert_eq!(empty, "No invoices\n");
        let listed = render(&json!([{
            "id": "inv",
            "status": "sent",
            "source": "stripe",
            "amount_cents": -150,
            "amount_paid_cents": 0,
            "destination": "trust",
            "external_id": "in_1"
        }]));
        assert!(
            listed.contains("inv · sent · stripe · -$1.50 · balance $0.00 · trust in_1"),
            "{listed}"
        );
        let draft = render(&json!({
            "invoice": {
                "id": "draft",
                "status": "draft",
                "source": "stripe",
                "amount_cents": "pending",
                "destination": null
            },
            "line_items": [{"unit_amount_cents": 2500, "description": "Retainer"}],
            "coupon": "SPRING",
            "allow_card": true
        }));
        assert!(draft.contains("$0.00"), "{draft}");
        assert!(draft.contains("Retainer"), "{draft}");
        assert!(
            draft.contains("coupon SPRING, applied by Stripe\n  payable by ACH or card"),
            "{draft}"
        );
        assert!(draft.contains("Draft only: review it"), "{draft}");
        let replacement = render(&json!({
            "id": "next",
            "status": "draft",
            "amount_cents": 1000,
            "replacement": {
                "original_total_cents": 5000,
                "carried_cents": 2500,
                "replacement_due_cents": 2500
            }
        }));
        assert!(
            replacement.contains("Original total  $50.00"),
            "{replacement}"
        );
        assert!(
            replacement.contains("Payments carried  $25.00"),
            "{replacement}"
        );
        assert!(
            replacement.contains("Replacement due  $25.00"),
            "{replacement}"
        );
        assert!(
            replacement.contains("invoice approve-replacement"),
            "{replacement}"
        );
        assert!(!replacement.contains("Draft only"), "{replacement}");

        assert_eq!(
            render_payments(&json!([])).unwrap(),
            "No payments recorded\n"
        );
        let missing = render_payments(&json!([{"received_on": "2026-11-29"}])).unwrap_err();
        assert!(
            missing.to_string().contains("missing payment ID"),
            "{missing}"
        );
        assert!(render_payments(&json!({"id": "not-a-list"})).is_err());
    }

    async fn mount(
        server: &wiremock::MockServer,
        project_id: Uuid,
        verb: &str,
        suffix: &str,
        status: u16,
        body: Value,
    ) {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        Mock::given(method(verb))
            .and(path(format!("/app/api/projects/{project_id}/{suffix}")))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(server)
            .await;
    }

    async fn mount_successful_invoice(
        server: &wiremock::MockServer,
        project_id: Uuid,
        invoice: Uuid,
        entry: Uuid,
        missing_link: Uuid,
    ) {
        mount(
            server,
            project_id,
            "GET",
            "invoices",
            200,
            json!([{"id": "inv", "status": "sent", "amount_cents": 100}]),
        )
        .await;
        mount(
            server,
            project_id,
            "GET",
            &format!("invoices/{invoice}/payments"),
            200,
            json!([]),
        )
        .await;
        mount(
            server,
            project_id,
            "POST",
            &format!("time-entries/{entry}/invoice"),
            200,
            json!({"id": entry}),
        )
        .await;
        mount(
            server,
            project_id,
            "POST",
            &format!("time-entries/{missing_link}/invoice"),
            200,
            json!({}),
        )
        .await;
        mount(
            server,
            project_id,
            "POST",
            "invoices/drafts",
            200,
            json!({"id": "draft", "status": "draft", "amount_cents": 100}),
        )
        .await;
    }

    #[tokio::test]
    async fn invoice_run_prints_the_site_answer_and_a_refusal() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::invoice_run_prints_the_site_answer_and_a_refusal"
        )) {
            return;
        }
        let elsewhere = tempfile::tempdir().unwrap();
        std::env::set_current_dir(elsewhere.path()).unwrap();
        let error = crate::projects::project_target(None, None).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("run in a Project checkout or provide --project"),
            "{error}"
        );
        assert_eq!(
            run(None, None, false, InvoiceCmd::List).await,
            ExitCode::FAILURE
        );

        let server = wiremock::MockServer::start().await;
        let project_id = Uuid::now_v7();
        let invoice = Uuid::now_v7();
        let entry = Uuid::now_v7();
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let missing_link = Uuid::now_v7();
        mount_successful_invoice(&server, project_id, invoice, entry, missing_link).await;
        let host = Some(server.uri());
        let project = Some(project_id.to_string());
        assert_eq!(
            run(host.as_deref(), project.as_deref(), true, InvoiceCmd::List).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run(host.as_deref(), project.as_deref(), false, InvoiceCmd::List).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run(
                host.as_deref(),
                project.as_deref(),
                false,
                InvoiceCmd::Payments { id: invoice }
            )
            .await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run(
                host.as_deref(),
                project.as_deref(),
                false,
                InvoiceCmd::LinkTime { invoice, entry }
            )
            .await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run(
                host.as_deref(),
                project.as_deref(),
                false,
                InvoiceCmd::LinkTime {
                    invoice,
                    entry: missing_link
                }
            )
            .await,
            ExitCode::FAILURE
        );
        assert_eq!(
            run(
                host.as_deref(),
                project.as_deref(),
                false,
                InvoiceCmd::Create(Box::new(draft_args(&["Retainer=25"])))
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn a_refused_invoice_names_the_status_and_the_reason() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let server = wiremock::MockServer::start().await;
        let project_id = Uuid::now_v7();
        let invoice = Uuid::now_v7();
        let route = format!("{}/app/api/projects/{project_id}", server.uri());
        mount(
            &server,
            project_id,
            "POST",
            &format!("invoices/{invoice}/void"),
            403,
            json!({"error": "invoice_generation_refused", "reason": "Needs a lawyer"}),
        )
        .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/invoices/{invoice}/uncollectible"
            )))
            .respond_with(ResponseTemplate::new(400).set_body_string("nope"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/invoices/{invoice}/send"
            )))
            .respond_with(
                ResponseTemplate::new(409)
                    .set_body_json(json!({"error": "closed", "reason": "ignored"})),
            )
            .mount(&server)
            .await;

        mount(
            &server,
            project_id,
            "POST",
            &format!("costs/{invoice}/invoice"),
            422,
            json!({
                "error": "project_cost_command_refused",
                "reason": "select the earlier invoice line",
            }),
        )
        .await;

        let cost = send(
            &route,
            "test-token",
            &InvoiceCmd::LinkCost {
                invoice,
                cost: invoice,
                line: None,
                reason: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            cost.to_string().contains("select the earlier invoice line"),
            "{cost}"
        );
        let refused = send(
            &route,
            "test-token",
            &InvoiceCmd::Void {
                id: invoice,
                reason: "Duplicate".into(),
            },
        )
        .await
        .unwrap_err();
        let refused_message = refused.to_string();
        assert!(
            refused_message.contains("refused (403") && refused_message.contains("Needs a lawyer"),
            "{refused_message}"
        );
        let raw = send(
            &route,
            "test-token",
            &InvoiceCmd::Uncollectible {
                id: invoice,
                reason: "Closed".into(),
            },
        )
        .await
        .unwrap_err();
        let raw_message = raw.to_string();
        assert!(
            raw_message.contains("refused (400") && raw_message.contains("nope"),
            "{raw_message}"
        );
        let named = send(&route, "test-token", &InvoiceCmd::Send { id: invoice })
            .await
            .unwrap_err();
        assert!(named.to_string().contains("closed"), "{named}");
        assert!(!named.to_string().contains("ignored"), "{named}");
    }

    #[tokio::test]
    async fn an_unreadable_invoice_response_names_the_parse_failure() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let server = wiremock::MockServer::start().await;
        let project_id = Uuid::now_v7();
        let route = format!("{}/app/api/projects/{project_id}", server.uri());
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/invoices/records"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string("not-json"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project_id}/invoices/stripe-records"
            )))
            .respond_with(
                ResponseTemplate::new(422)
                    .set_body_json(json!({"error": "invoice_generation_refused"})),
            )
            .mount(&server)
            .await;
        let unparsed = send(
            &route,
            "test-token",
            &InvoiceCmd::Record {
                method: Method::Check,
                external_id: "1001".into(),
                amount: "10".into(),
                issued_on: "2026-11-01".parse().unwrap(),
                paid: true,
                memo: Some("Check".into()),
            },
        )
        .await
        .unwrap_err();
        assert!(
            format!("{unparsed:#}").contains("parse the invoice response"),
            "{unparsed:#}"
        );
        let generated = send(
            &route,
            "test-token",
            &InvoiceCmd::ImportStripe {
                external_id: "in_1".into(),
                account: Account::Trust,
            },
        )
        .await
        .unwrap_err();
        assert!(
            generated.to_string().contains("invoice_generation_refused"),
            "{generated}"
        );
        let unreachable = send("http://127.0.0.1:9", "test-token", &InvoiceCmd::List)
            .await
            .unwrap_err();
        assert!(
            format!("{unreachable:#}").contains("send the invoice request"),
            "{unreachable:#}"
        );
        let insecure = send("http://example.test", "test-token", &InvoiceCmd::List)
            .await
            .unwrap_err();
        assert!(
            insecure
                .to_string()
                .contains("authenticated transfers require HTTPS"),
            "{insecure}"
        );
    }

    #[test]
    fn an_attached_pdf_names_the_printed_number_total_and_currency() {
        let invoice = Uuid::now_v7().to_string();
        let document = Uuid::now_v7().to_string();
        let args = [
            "attach-pdf",
            invoice.as_str(),
            document.as_str(),
            "--invoice-number",
            "INV-0007",
            "--amount",
            "$1,250.50",
            "--currency",
            "usd",
        ];
        assert_eq!(
            body(&args).unwrap(),
            json!({"document_id": document, "invoice_number": "INV-0007",
                   "amount_cents": 125_050, "currency": "USD"})
        );
    }

    #[test]
    fn an_option_without_a_line_number_is_refused() {
        let error = numbered("no number", 2).unwrap_err().to_string();
        assert!(error.contains("name the line number first"), "{error}");
    }
}
