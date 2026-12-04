//! `POST /app/portal/expenses`: the New expense drawer (`webapp::billing_expenses`), from Billing › Expenses and
//! from a matter's Billing tab alike. The form is multipart because it carries the receipt; `_csrf` comes first and
//! is checked before any bytes are read. The receipt is filed on the matter and the confirmed, unbilled cost is
//! posted against it (`store::project_costs::create_hand_entered`), then the lawyer returns to the page they came
//! from with a flash naming what happened.
use axum::extract::{Extension, Multipart, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::NaiveDate;
use model::documents::ExpenseCategory;
use tower_cookies::Cookies;
use uuid::Uuid;

use crate::admin::{not_found_response, AdminState};
use crate::session::SessionData;

/// The largest receipt the drawer accepts: a phone photo or a scanned PDF.
pub(crate) const MAX_RECEIPT_BYTES: usize = 25 * 1024 * 1024;

/// The drawer's fields as they arrived.
#[derive(Debug, Default)]
pub(crate) struct ExpenseFields {
    pub return_to: Option<String>,
    pub key: String,
    pub project: String,
    pub day: String,
    pub amount: String,
    pub payee: String,
    pub category: String,
    pub description: String,
    /// The receipt's bytes, content type and filename.
    pub receipt: Option<(Vec<u8>, String, String)>,
}

/// A checked entry, ready to post.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Expense {
    pub key: Uuid,
    pub project: String,
    pub day: NaiveDate,
    pub amount_cents: i64,
    pub payee: String,
    pub category: ExpenseCategory,
    pub description: String,
}

/// Dollars as a lawyer types them: `270`, `270.5`, `$1,270.00`.
fn cents(raw: &str) -> Option<i64> {
    let plain: String = raw
        .trim()
        .trim_start_matches('$')
        .chars()
        .filter(|c| *c != ',' && !c.is_whitespace())
        .collect();
    store::project_costs::cents_from_exact_decimal(&plain)
        .ok()
        .filter(|c| *c > 0)
}

/// Check the drawer's fields. The error is the sentence the lawyer sees.
pub(crate) fn check(fields: &ExpenseFields, today: NaiveDate) -> Result<Expense, &'static str> {
    let key = fields
        .key
        .parse::<Uuid>()
        .map_err(|_| "The form expired. Open New expense again.")?;
    if fields.project.trim().is_empty() {
        return Err("Choose the matter the expense is for.");
    }
    let day = NaiveDate::parse_from_str(fields.day.trim(), "%Y-%m-%d")
        .ok()
        .filter(|d| *d <= today)
        .ok_or("Enter the date the expense was paid, today or earlier.")?;
    let amount_cents =
        cents(&fields.amount).ok_or("Enter the amount in dollars and cents, such as 270.00.")?;
    let payee = fields.payee.trim();
    if payee.is_empty() {
        return Err("Enter who was paid.");
    }
    let description = fields.description.trim();
    if description.is_empty() {
        return Err("Describe the expense as the client should see it.");
    }
    let category = serde_json::from_value::<ExpenseCategory>(serde_json::Value::String(
        fields.category.clone(),
    ))
    .ok()
    .filter(|c| *c != ExpenseCategory::AiModelUsage)
    .ok_or("Choose a category.")?;
    if fields
        .receipt
        .as_ref()
        .is_none_or(|(bytes, _, _)| bytes.is_empty())
    {
        return Err("Attach the receipt.");
    }
    Ok(Expense {
        key,
        project: fields.project.trim().to_string(),
        day,
        amount_cents,
        payee: payee.to_string(),
        category,
        description: description.to_string(),
    })
}

/// The page to return to: the matter's Billing tab it came from, else Billing › Expenses.
fn expense_return(page: Option<&str>) -> String {
    crate::project_billing_forms::matter_billing_page(page)
        .unwrap_or_else(|| webapp::billing_expenses::PATH.to_string())
}

async fn read_fields(multipart: &mut Multipart) -> Result<ExpenseFields, StatusCode> {
    let mut fields = ExpenseFields::default();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?
    {
        let name = field.name().unwrap_or_default().to_string();
        if name == "receipt" {
            let filename = field
                .file_name()
                .map_or_else(|| "receipt".to_string(), String::from);
            let content_type = field
                .content_type()
                .map_or_else(|| "application/octet-stream".to_string(), String::from);
            let bytes = field
                .bytes()
                .await
                .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
            if !bytes.is_empty() {
                fields.receipt = Some((bytes.to_vec(), content_type, filename));
            }
            continue;
        }
        let value = field.text().await.map_err(|_| StatusCode::BAD_REQUEST)?;
        match name.as_str() {
            "return_to" => fields.return_to = Some(value),
            "key" => fields.key = value,
            "project" => fields.project = value,
            "day" => fields.day = value,
            "amount" => fields.amount = value,
            "payee" => fields.payee = value,
            "category" => fields.category = value,
            "description" => fields.description = value,
            _ => {}
        }
    }
    Ok(fields)
}

/// `POST /app/portal/expenses`.
pub(crate) async fn create(
    State(state): State<AdminState>,
    cookies: Cookies,
    session: Option<Extension<SessionData>>,
    brand: Option<Extension<views::brand::BrandKey>>,
    mut multipart: Multipart,
) -> Response {
    use crate::project_billing_forms::back_to_page;

    let Some(Extension(session)) =
        session.filter(|s| s.role.is_lawyer_tier() && s.viewing_as_dri.is_none())
    else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    if let Err(status) =
        crate::csrf::require_multipart_csrf(&cookies, &session, &mut multipart).await
    {
        return status.into_response();
    }
    let fields = match read_fields(&mut multipart).await {
        Ok(fields) => fields,
        Err(status) => return status.into_response(),
    };
    let back = expense_return(fields.return_to.as_deref());
    let today = chrono::Utc::now().date_naive();
    let expense = match check(&fields, today) {
        Ok(expense) => expense,
        Err(message) => return back_to_page(&back, None, Some(message)),
    };
    let brand = brand.map(|Extension(b)| b).unwrap_or_default();
    let Ok(projects) = store::access::visible_lawyer_projects_for_brand(
        &state.application_store,
        Some(actor),
        session.role,
        brand.as_str(),
    )
    .await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(project) = projects.iter().find(|p| p.code == expense.project) else {
        return not_found_response();
    };
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some((bytes, content_type, filename)) = fields.receipt.as_ref() else {
        return back_to_page(&back, None, Some("Attach the receipt."));
    };
    let hand = store::project_costs::HandExpense {
        key: expense.key,
        occurred_on: expense.day,
        payee: &expense.payee,
        category: expense.category,
        description: &expense.description,
        amount_cents: expense.amount_cents,
        filename,
        content_type,
        bytes,
    };
    match store::project_costs::create_hand_entered(
        &state.application_store,
        &state.storage,
        &pg,
        project.id,
        actor,
        &hand,
    )
    .await
    {
        Ok(_) => back_to_page(&back, Some("Saved the expense"), None),
        Err(error) => {
            tracing::warn!(%error, project = %project.code, "hand-entered expense was refused");
            back_to_page(
                &back,
                None,
                Some("The expense was not saved. Check the receipt and amount, then try again."),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled() -> ExpenseFields {
        ExpenseFields {
            return_to: None,
            key: Uuid::nil().to_string(),
            project: "sample-litigation".into(),
            day: "2026-12-02".into(),
            amount: "$1,270.5".into(),
            payee: " Clark County Clerk ".into(),
            category: "court_filing_fee".into(),
            description: "Filing fee for the answer".into(),
            receipt: Some((b"%PDF".to_vec(), "application/pdf".into(), "r.pdf".into())),
        }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 3).unwrap()
    }

    #[test]
    fn a_filled_drawer_becomes_an_expense_in_cents() {
        let expense = check(&filled(), today()).unwrap();
        assert_eq!(expense.amount_cents, 127_050);
        assert_eq!(expense.payee, "Clark County Clerk");
        assert_eq!(expense.category, ExpenseCategory::CourtFilingFee);
        assert_eq!(cents("270"), Some(27_000));
        assert_eq!(cents("0"), None);
        assert_eq!(cents("12.345"), None);
        assert_eq!(cents("-5"), None);
    }

    #[test]
    fn every_offered_category_is_one_the_store_accepts() {
        for (value, _) in webapp::billing_expenses::CATEGORIES {
            let fields = ExpenseFields {
                category: value.into(),
                ..filled()
            };
            assert!(check(&fields, today()).is_ok(), "{value}");
        }
        // Every category but model usage is offered, under the model's own label.
        let offered: Vec<_> = webapp::billing_expenses::CATEGORIES
            .iter()
            .map(|(value, label)| {
                let category: ExpenseCategory =
                    serde_json::from_value(serde_json::Value::String((*value).into())).unwrap();
                assert_eq!(category.label(), *label, "{value}");
                category
            })
            .collect();
        for category in ExpenseCategory::ALL {
            assert_eq!(
                offered.contains(&category),
                category != ExpenseCategory::AiModelUsage,
                "{category:?}"
            );
        }
        let usage = ExpenseFields {
            category: "ai_model_usage".into(),
            ..filled()
        };
        assert_eq!(check(&usage, today()), Err("Choose a category."));
    }

    #[test]
    fn a_drawer_without_a_receipt_or_with_a_future_date_is_refused() {
        let no_receipt = ExpenseFields {
            receipt: None,
            ..filled()
        };
        assert_eq!(check(&no_receipt, today()), Err("Attach the receipt."));
        let future = ExpenseFields {
            day: "2026-12-04".into(),
            ..filled()
        };
        assert!(check(&future, today()).is_err());
        let no_matter = ExpenseFields {
            project: " ".into(),
            ..filled()
        };
        assert!(check(&no_matter, today()).is_err());
    }

    #[test]
    fn an_expense_returns_to_its_matter_or_to_expenses() {
        assert_eq!(
            expense_return(Some("/app/projects/sample-litigation/finances")),
            "/app/projects/sample-litigation/finances"
        );
        assert_eq!(
            expense_return(Some("https://evil.example/")),
            webapp::billing_expenses::PATH
        );
        assert_eq!(expense_return(None), webapp::billing_expenses::PATH);
    }
}
