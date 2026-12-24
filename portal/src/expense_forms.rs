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
    /// "Record expense": the receipt already filed on the matter, in place of an attached file.
    pub receipt_document: String,
}

/// The receipt behind a checked entry.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Receipt<'a> {
    /// Already filed on the matter.
    Filed(Uuid),
    /// The attached file's bytes, content type and filename.
    Attached(&'a (Vec<u8>, String, String)),
}

/// A checked entry, ready to post.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Expense<'a> {
    pub key: Uuid,
    pub project: String,
    pub day: NaiveDate,
    pub amount_cents: i64,
    pub payee: String,
    pub category: ExpenseCategory,
    pub description: String,
    pub receipt: Receipt<'a>,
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
pub(crate) fn check(fields: &ExpenseFields, today: NaiveDate) -> Result<Expense<'_>, &'static str> {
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
    let receipt = match fields.receipt_document.trim() {
        "" => Receipt::Attached(
            fields
                .receipt
                .as_ref()
                .filter(|(bytes, _, _)| !bytes.is_empty())
                .ok_or("Attach the receipt.")?,
        ),
        id => Receipt::Filed(
            id.parse::<Uuid>()
                .map_err(|_| "The receipt was not found. Open Record expense again.")?,
        ),
    };
    Ok(Expense {
        key,
        project: fields.project.trim().to_string(),
        day,
        amount_cents,
        payee: payee.to_string(),
        category,
        description: description.to_string(),
        receipt,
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
            "receipt_document" => fields.receipt_document = value,
            _ => {}
        }
    }
    Ok(fields)
}

/// `POST /app/portal/expenses`.
/// Record an expense from a receipt already filed in the matter's Costs folder.
async fn record_filed(
    state: &AdminState,
    pg: &store::postgres::PostgresDb,
    project: &store::projects::Project,
    actor: Uuid,
    expense: &Expense<'_>,
    receipt_document_id: Uuid,
    back: &str,
) -> Response {
    use crate::project_billing_forms::back_to_page;
    let filed = store::project_costs::FiledReceiptExpense {
        receipt_document_id,
        occurred_on: expense.day,
        payee: &expense.payee,
        category: expense.category,
        description: &expense.description,
        amount_cents: expense.amount_cents,
    };
    match store::project_costs::record_from_filed_receipt(
        &state.application_store,
        pg,
        project.id,
        actor,
        &filed,
    )
    .await
    {
        Ok(_) => back_to_page(back, Some("Recorded the expense"), None),
        Err(store::project_costs::ProjectCostError::ReceiptTaken) => back_to_page(
            back,
            None,
            Some("That receipt already supports an expense with different details."),
        ),
        Err(error) => {
            tracing::warn!(%error, project = %project.code, "expense from a filed receipt was refused");
            back_to_page(
                back,
                None,
                Some("The expense was not recorded. Check the receipt and amount, then try again."),
            )
        }
    }
}

pub(crate) async fn create(
    State(state): State<AdminState>,
    cookies: Cookies,
    session: Option<Extension<SessionData>>,
    _brand: Option<Extension<views::brand::BrandKey>>,
    mut multipart: Multipart,
) -> Response {
    use crate::project_billing_forms::back_to_page;

    let Some(Extension(session)) = session.filter(|s| s.role.is_lawyer_tier()) else {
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
    let Ok(projects) = store::access::billing_projects_for_lawyer(
        &state.application_store,
        Some(actor),
        session.role,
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
    let (bytes, content_type, filename) = match expense.receipt {
        Receipt::Attached(receipt) => receipt,
        Receipt::Filed(id) => {
            return record_filed(&state, &pg, project, actor, &expense, id, &back).await
        }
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
pub(crate) mod tests {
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
            receipt_document: String::new(),
        }
    }

    #[test]
    fn a_receipt_filed_in_costs_stands_in_for_the_attachment() {
        let id = Uuid::from_u128(9);
        let fields = ExpenseFields {
            receipt: None,
            receipt_document: id.to_string(),
            ..filled()
        };
        assert_eq!(check(&fields, today()).unwrap().receipt, Receipt::Filed(id));
        let garbled = ExpenseFields {
            receipt: None,
            receipt_document: "not-a-receipt".into(),
            ..filled()
        };
        assert!(check(&garbled, today()).is_err());
        let attached = filled();
        assert_eq!(
            check(&attached, today()).unwrap().receipt,
            Receipt::Attached(attached.receipt.as_ref().unwrap())
        );
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 3).unwrap()
    }

    #[test]
    fn a_filled_drawer_becomes_an_expense_in_cents() {
        let fields = filled();
        let expense = check(&fields, today()).unwrap();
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
        let no_payee = ExpenseFields {
            payee: " ".into(),
            ..filled()
        };
        assert_eq!(check(&no_payee, today()), Err("Enter who was paid."));
        let no_description = ExpenseFields {
            description: String::new(),
            ..filled()
        };
        assert_eq!(
            check(&no_description, today()),
            Err("Describe the expense as the client should see it.")
        );
    }

    #[test]
    fn an_expense_returns_to_its_matter_or_to_expenses() {
        assert_eq!(
            expense_return(Some("/app/projects/sample-litigation/billing")),
            "/app/projects/sample-litigation/billing"
        );
        assert_eq!(
            expense_return(Some("https://evil.example/")),
            webapp::billing_expenses::PATH
        );
        assert_eq!(expense_return(None), webapp::billing_expenses::PATH);
    }

    /// The admin console's state over `db`, as `crate::test_support::app_state` builds it.
    pub(crate) async fn admin_state(db: store::application_store::ApplicationStore) -> AdminState {
        let crate::AppState {
            application_store,
            workflow_runtime,
            signature_provider,
            questionnaire_runtime,
            storage,
            assets_storage,
            forms_registry,
            email,
            billing_provider,
            contract_reviewer,
            bootstrap_owner_email,
            on_call_lawyer_email,
            sessions,
            attachment_scanner,
            runtime_kms,
            ..
        } = crate::test_support::app_state(db).await;
        AdminState {
            application_store,
            workflow_runtime,
            signature_provider,
            retainer_intake_questionnaire: workflows::retainer_intake_questionnaire(),
            questionnaire_runtime,
            storage,
            assets_storage,
            forms_registry,
            email,
            billing_provider,
            contract_reviewer,
            bootstrap_owner_email,
            on_call_lawyer_email,
            bootstrap_company: "Test Firm".to_string(),
            sessions,
            secure_cookies: false,
            attachment_scanner,
            runtime_kms,
            twilio_registry: None,
        }
    }

    /// The JSON API's state over `db`, as `crate::test_support::app_state` builds it.
    pub(crate) async fn api_state(
        db: store::application_store::ApplicationStore,
    ) -> crate::api::ApiState {
        let app = crate::test_support::app_state(db).await;
        crate::api::ApiState {
            jev: None,
            application_store: app.application_store,
            email: app.email,
            bootstrap_owner_email: app.bootstrap_owner_email,
            bootstrap_company: "Synthetic Firm".into(),
            questionnaire_runtime: app.questionnaire_runtime,
            storage: app.storage,
            workflow_runtime: app.workflow_runtime,
            assets_storage: app.assets_storage,
            forms_registry: app.forms_registry,
            signature_provider: app.signature_provider,
            contract_reviewer: app.contract_reviewer,
            integration_providers: app.integration_providers,
            billing_provider: app.billing_provider,
            canonical_base_url: None,
        }
    }

    /// A seeded open matter and a lawyer session participating on it.
    pub(crate) async fn lawyer_on_matter(
        db: &store::application_store::ApplicationStore,
        name: &str,
        email: &str,
    ) -> (store::projects::Project, SessionData) {
        store::test_support::seed_compiled_brands_postgres(db).await;
        let project = store::test_support::seed_project(db, name).await;
        let lawyer = store::persons::create(
            db,
            &store::persons::NewPerson::with_role(
                "Matter Lawyer",
                email,
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        store::participation::add_participant(
            db,
            &store::participation::AddParticipantCommand {
                project_id: project.id,
                person_id: lawyer.id,
                dri: store::participation::DriRequest::Designate(store::projects::DriSide::Lawyer),
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
        let mut session = SessionData::fresh("lawyer", store::persons::Role::Lawyer);
        session.person_id = Some(lawyer.id);
        (project, session)
    }

    /// The `Location` a redirect names.
    pub(crate) fn location(response: &Response) -> String {
        response
            .headers()
            .get(axum::http::header::LOCATION)
            .expect("a redirect names its Location")
            .to_str()
            .unwrap()
            .to_string()
    }

    async fn multipart(fields: &[(&str, &str)], receipt: Option<&[u8]>) -> Multipart {
        use axum::extract::FromRequest;
        let boundary = "synthetic-boundary";
        let mut body = Vec::new();
        for (name, value) in fields {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                    .as_bytes(),
            );
        }
        if let Some(bytes) = receipt {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"receipt\"; filename=\"receipt.pdf\"\r\nContent-Type: application/pdf\r\n\r\n").as_bytes(),
            );
            body.extend_from_slice(bytes);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let request = axum::http::Request::builder()
            .method("POST")
            .header(
                axum::http::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(axum::body::Body::from(body))
            .unwrap();
        Multipart::from_request(request, &()).await.unwrap()
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn the_drawer_saves_records_and_refuses_expenses_on_the_lawyers_matters() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (project, session) =
                lawyer_on_matter(&db, "expense drawer", "expense-lawyer@example.com").await;
            let state = admin_state(db.clone()).await;
            let code = project.code.clone();
            let billing = format!("/app/projects/{code}/billing");
            let key = Uuid::now_v7().to_string();
            let fields = |key: &str, project: &str, receipt_document: &str| {
                vec![
                    ("return_to".to_string(), billing.clone()),
                    ("key".to_string(), key.to_string()),
                    ("project".to_string(), project.to_string()),
                    ("day".to_string(), "2026-12-01".to_string()),
                    ("amount".to_string(), "$270.00".to_string()),
                    ("payee".to_string(), "Clark County Clerk".to_string()),
                    ("category".to_string(), "court_filing_fee".to_string()),
                    ("description".to_string(), "Filing fee".to_string()),
                    ("receipt_document".to_string(), receipt_document.to_string()),
                    ("ignored".to_string(), "x".to_string()),
                ]
            };
            let post = |session: Option<SessionData>,
                        fields: Vec<(String, String)>,
                        receipt: Option<&'static [u8]>| {
                let state = state.clone();
                async move {
                    let borrowed: Vec<(&str, &str)> = fields
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    create(
                        State(state),
                        Cookies::default(),
                        session.map(Extension),
                        None,
                        multipart(&borrowed, receipt).await,
                    )
                    .await
                }
            };
            let pdf: &'static [u8] = b"%PDF-1.7\nsynthetic receipt\n%%EOF";

            // Only a lawyer with a person record reaches the drawer.
            let client = SessionData::fresh("client", store::persons::Role::Client);
            assert_eq!(
                post(Some(client), fields(&key, &code, ""), Some(pdf))
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                post(None, fields(&key, &code, ""), Some(pdf))
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );
            let anonymous = SessionData::fresh("lawyer", store::persons::Role::Lawyer);
            assert_eq!(
                post(Some(anonymous), fields(&key, &code, ""), Some(pdf))
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );

            // A refused check returns to the page with its sentence.
            let refused = post(Some(session.clone()), fields(&key, &code, ""), None).await;
            assert_eq!(
                location(&refused),
                format!("{billing}?error=Attach%20the%20receipt.")
            );

            // Another lawyer's matter is not found.
            assert_eq!(
                post(
                    Some(session.clone()),
                    fields(&key, "not-my-matter", ""),
                    Some(pdf)
                )
                .await
                .status(),
                StatusCode::NOT_FOUND
            );

            let saved = post(Some(session.clone()), fields(&key, &code, ""), Some(pdf)).await;
            assert_eq!(
                location(&saved),
                format!("{billing}?flash=Saved%20the%20expense")
            );
            let pg = store::postgres::PostgresDb::from_env().await.unwrap();
            let costs = store::project_costs::list_for_project(&pg, project.id)
                .await
                .unwrap();
            assert_eq!(costs.len(), 1);
            assert_eq!(costs[0].amount_cents, 27_000);
            assert_eq!(costs[0].payee, "Clark County Clerk");

            // The same receipt cannot back a second expense with other details.
            let taken = costs[0].receipt_document_id.to_string();
            let refused = post(
                Some(session.clone()),
                fields(&Uuid::now_v7().to_string(), &code, &taken),
                None,
            )
            .await;
            assert!(location(&refused).contains("error=That%20receipt%20already"));

            // A receipt that is not on the matter is refused.
            let missing = post(
                Some(session.clone()),
                fields(
                    &Uuid::now_v7().to_string(),
                    &code,
                    &Uuid::now_v7().to_string(),
                ),
                None,
            )
            .await;
            assert!(location(&missing).contains("error=The%20expense%20was%20not%20recorded"));

            // A receipt already filed on the matter records the expense.
            let filed = store::documents::ingest_bytes(
                &db,
                &state.storage,
                &store::documents::IngestArgs {
                    project_id: project.id,
                    kind: "receipt",
                    visibility: "internal",
                    source: "upload",
                    filename: "filed-receipt.pdf",
                    content_type: "application/pdf",
                    description: None,
                    secondary_storage_key: None,
                },
                b"%PDF-1.7\nfiled receipt\n%%EOF",
            )
            .await
            .unwrap();
            let recorded = post(
                Some(session.clone()),
                fields(
                    &Uuid::now_v7().to_string(),
                    &code,
                    &filed.asset_id.to_string(),
                ),
                None,
            )
            .await;
            assert_eq!(
                location(&recorded),
                format!("{billing}?flash=Recorded%20the%20expense")
            );
            assert_eq!(
                store::project_costs::list_for_project(&pg, project.id)
                    .await
                    .unwrap()
                    .len(),
                2
            );
        })
        .await;
    }

    /// A form without its browser token, or a write the store refuses, saves
    /// no expense and tells the lawyer.
    #[tokio::test]
    async fn a_forged_unreadable_or_refused_expense_is_not_recorded() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) =
                lawyer_on_matter(&db, "refused expense", "refused-expense@example.com").await;
            let state = admin_state(db.clone()).await;
            let csrf = session.csrf_token.clone();
            let key = Uuid::now_v7().to_string();
            let post = |token: String| {
                let (state, session) = (state.clone(), session.clone());
                let (code, key) = (project.code.clone(), key.clone());
                async move {
                    let fields = [
                        ("_csrf", token.as_str()),
                        ("key", key.as_str()),
                        ("project", code.as_str()),
                        ("day", "2026-12-01"),
                        ("amount", "270.00"),
                        ("payee", "Synthetic Clerk"),
                        ("category", "court_filing_fee"),
                        ("description", "Filing fee"),
                    ];
                    let form = multipart(&fields, Some(b"%PDF-1.7\nsynthetic\n%%EOF")).await;
                    create(
                        State(state),
                        Cookies::default(),
                        Some(Extension(session)),
                        None,
                        form,
                    )
                    .await
                }
            };
            store::test_support::refuse_writes(&pg, "project_costs").await;
            let refused = post(csrf.clone()).await;
            store::test_support::accept_writes(&pg, "project_costs").await;
            assert!(location(&refused).contains("error=The%20expense%20was%20not%20saved"));
            let store_away = post(csrf.clone());
            let away =
                Box::pin(async { store_away.await.status() == StatusCode::SERVICE_UNAVAILABLE });
            assert!(store::faulty_postgres::refused_while_unconfigured(&pg, away).await);
            store::test_support::hide_table(&pg, "project_list").await;
            let unread = post(csrf).await;
            store::test_support::restore_table(&pg, "project_list").await;
            assert_eq!(unread.status(), StatusCode::SERVICE_UNAVAILABLE);
            let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM project_costs")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(recorded, 0);
        })
        .await;
    }

    /// A receipt posted without a file name or type is still read as the
    /// receipt, and a form with a mismatched token never reaches the store.
    #[tokio::test]
    async fn an_unnamed_receipt_is_read_and_a_forged_form_is_refused() {
        use axum::extract::FromRequest as _;
        store::test_support::with_native_application_fixture(|db, _| async move {
            let body = "--sep\r\nContent-Disposition: form-data; name=\"receipt\"\r\n\r\n\
                        synthetic\r\n--sep--\r\n";
            let form = async |body: &'static str| {
                let request = axum::http::Request::post("/")
                    .header("content-type", "multipart/form-data; boundary=sep")
                    .body(axum::body::Body::from(body))
                    .unwrap();
                Multipart::from_request(request, &()).await.unwrap()
            };
            let fields = read_fields(&mut form(body).await).await.unwrap();
            let (bytes, kind, name) = fields.receipt.unwrap();
            assert_eq!(bytes, b"synthetic");
            assert_eq!(
                (kind.as_str(), name.as_str()),
                ("application/octet-stream", "receipt")
            );

            let (_, session) =
                lawyer_on_matter(&db, "forged expense", "forged-expense@example.com").await;
            let state = admin_state(db.clone()).await;
            let cookies = Cookies::default();
            cookies.add(tower_cookies::Cookie::new(
                crate::session::SESSION_COOKIE_NAME,
                "synthetic",
            ));
            let post = |cookies: Cookies, form: Multipart| {
                create(
                    State(state.clone()),
                    cookies,
                    Some(Extension(session.clone())),
                    None,
                    form,
                )
            };
            let forged = post(cookies, form(body).await).await;
            assert_eq!(forged.status(), StatusCode::FORBIDDEN);
            let torn = post(Cookies::default(), form("not multipart").await).await;
            assert_eq!(torn.status(), StatusCode::BAD_REQUEST);
        })
        .await;
    }
}
