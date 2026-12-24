//! Match a Project receipt against the owning Firm's read-only Mercury feed.

use std::sync::Arc;

use chrono::{Days, NaiveDate};
use cloud::mercury::Transaction;
use futures::{future::BoxFuture, FutureExt as _, TryFutureExt as _};
use serde::Serialize;
use store::{documents::ReceiptMetadata, firm_secrets, project_costs as costs};
use uuid::Uuid;

use crate::api::ApiState;

const WINDOW_DAYS: u64 = 3;

#[derive(Serialize)]
pub(crate) struct Candidate {
    pub id: Uuid,
    occurred_on: NaiveDate,
    status: String,
    payee: String,
}

pub(crate) async fn candidates(
    state: &ApiState,
    project_id: Uuid,
    receipt: &ReceiptMetadata,
    occurred_on: NaiveDate,
) -> Result<Option<Vec<Candidate>>, ()> {
    if receipt.currency != "USD" {
        return Ok(Some(Vec::new()));
    }
    let firm = store::projects::find_by_id(&state.application_store, project_id)
        .await
        .map_err(|_| ())?
        .and_then(|project| project.firm_id);
    let Some(firm) = firm else { return Ok(None) };
    let kms = crate::integrations::runtime_kms_from_env().await;
    let kms = kms.as_ref();
    feed_candidates(state, firm, kms, receipt, occurred_on, &mercury_search).await
}

/// The Firm's own card charges that match, or `None` when it has no Mercury token.
async fn feed_candidates(
    state: &ApiState,
    firm: Uuid,
    kms: &dyn cloud::RuntimeKms,
    receipt: &ReceiptMetadata,
    occurred_on: NaiveDate,
    account: &(dyn Fn(&str) -> Result<Box<Search<'static>>, ()> + Sync),
) -> Result<Option<Vec<Candidate>>, ()> {
    let credential = match firm_secrets::resolve_firm_credential(
        &state.application_store,
        firm,
        firm_secrets::IntegrationProvider::Mercury,
        firm_secrets::IntegrationSecretKind::MercuryReadToken,
        kms,
    )
    .await
    {
        Ok(credential) => credential,
        Err(firm_secrets::SecretStoreError::NotConfigured { .. }) => return Ok(None),
        Err(_) => return Err(()),
    };
    let token = credential.expose_for_provider_call().map_err(|_| ())?;
    let search = account(token)?;
    let matches = matching_charges(receipt, occurred_on, &*search).await?;
    Ok(Some(matches))
}

type Search<'a> = dyn Fn(NaiveDate, NaiveDate, String) -> BoxFuture<'a, Result<Vec<Transaction>, ()>>
    + Send
    + Sync
    + 'a;

/// Card charges of the Mercury account `token` opens.
fn mercury_search(token: &str) -> Result<Box<Search<'static>>, ()> {
    let client = Arc::new(cloud::mercury::Mercury::new(token).map_err(|_| ())?);
    Ok(Box::new(move |start, end, payee: String| {
        let client = Arc::clone(&client);
        async move { client.search_receipt_charges(start, end, &payee).await }
            .map_err(drop)
            .boxed()
    }))
}

/// The charges within the window of `occurred_on` that match `receipt`, read
/// through `search` (start, end, payee). A payee the feed does not name is
/// retried as a blank search over every charge in the window.
async fn matching_charges(
    receipt: &ReceiptMetadata,
    occurred_on: NaiveDate,
    search: &Search<'_>,
) -> Result<Vec<Candidate>, ()> {
    let start = occurred_on
        .checked_sub_days(Days::new(WINDOW_DAYS))
        .ok_or(())?;
    let end = occurred_on
        .checked_add_days(Days::new(WINDOW_DAYS))
        .ok_or(())?;
    let mut charges = search(start, end, receipt.payee.trim().to_owned()).await?;
    let mut payee = Some(receipt.payee.as_str());
    let named = |charges: &[Transaction], payee: Option<&str>| {
        charges.iter().any(|transaction| {
            match_charge(transaction, payee, receipt.amount_cents, occurred_on).is_some()
        })
    };
    // The card statement may name the processor, not the payee (a court fee paid through "I3 Verticals"): with no
    // charge under the payee's name, every card charge of the exact amount in the window is a candidate. The lawyer
    // picks one, or none.
    if !named(&charges, payee) {
        charges = search(start, end, String::new()).await?;
        payee = None;
    }
    let mut matches: Vec<_> = charges
        .into_iter()
        .filter_map(|transaction| {
            let date = match_charge(&transaction, payee, receipt.amount_cents, occurred_on)?;
            Some(Candidate {
                id: transaction.id,
                occurred_on: date,
                status: transaction.status,
                payee: transaction
                    .counterparty_name
                    .unwrap_or_else(|| receipt.payee.clone()),
            })
        })
        .collect();
    matches.sort_unstable_by_key(|candidate| candidate.id);
    matches.dedup_by_key(|candidate| candidate.id);
    Ok(matches)
}

pub(crate) enum ImportMatch<'a> {
    Unique(&'a costs::ProjectCost),
    Ambiguous,
}

/// A charge and a receipt must identify each other uniquely within the import window.
pub(crate) fn import_matches<'a>(
    transactions: &[Transaction],
    pending: &'a [costs::ProjectCost],
    projects: &[(String, Uuid)],
) -> std::collections::HashMap<Uuid, ImportMatch<'a>> {
    use std::collections::HashMap;

    let mut by_transaction: HashMap<Uuid, Vec<&costs::ProjectCost>> = HashMap::new();
    let mut by_cost: HashMap<Uuid, usize> = HashMap::new();
    for transaction in transactions.iter().filter(|row| row.status == "sent") {
        let codes: Vec<_> = projects
            .iter()
            .filter(|(code, _)| {
                [
                    transaction.counterparty_name.as_deref(),
                    transaction.source_description.as_deref(),
                    transaction.note.as_deref(),
                    transaction.category.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|text| costs::project_code_token_match(code, text))
            })
            .collect();
        for cost in pending {
            if !codes.is_empty() && !matches!(codes.as_slice(), [(_, id)] if *id == cost.project_id)
            {
                continue;
            }
            if match_charge(
                transaction,
                Some(&cost.payee),
                cost.amount_cents,
                cost.occurred_on,
            )
            .is_some()
            {
                by_transaction.entry(transaction.id).or_default().push(cost);
                *by_cost.entry(cost.id).or_default() += 1;
            }
        }
    }
    by_transaction
        .into_iter()
        .map(|(transaction, costs)| {
            let matched = match costs.as_slice() {
                [cost] if by_cost.get(&cost.id) == Some(&1) => ImportMatch::Unique(cost),
                _ => ImportMatch::Ambiguous,
            };
            (transaction, matched)
        })
        .collect()
}

fn words(text: &str) -> String {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The charge's date when it is a pending or posted card debit of exactly `amount_cents` within the window of
/// `occurred_on`, and, when `payee` is given, names the payee.
pub(crate) fn match_charge(
    transaction: &Transaction,
    payee: Option<&str>,
    amount_cents: i64,
    occurred_on: NaiveDate,
) -> Option<NaiveDate> {
    if !matches!(transaction.status.as_str(), "pending" | "sent")
        || !matches!(
            transaction.kind.as_deref(),
            Some("creditCardTransaction" | "debitCardTransaction")
        )
        || costs::cents_from_exact_decimal(transaction.amount.get()).ok()? != -amount_cents
    {
        return None;
    }
    let date = transaction
        .created_at
        .as_deref()
        .or(transaction.posted_at.as_deref())?
        .get(..10)?
        .parse::<NaiveDate>()
        .ok()?;
    if (date - occurred_on).num_days().unsigned_abs() > WINDOW_DAYS {
        return None;
    }
    let Some(payee) = payee else {
        return Some(date);
    };
    let payee = words(payee);
    if payee.is_empty() {
        return None;
    }
    let payee = format!(" {payee} ");
    [
        transaction.counterparty_name.as_deref(),
        transaction.source_description.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|description| format!(" {} ", words(description)).contains(&payee))
    .then_some(date)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_pending_and_posted_card_debits_with_the_exact_amount_and_payee() {
        let date = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
        for (status, amount, merchant, created_at, expected) in [
            ("pending", -10, "EXAMPLE MAIL", "2026-10-01T12:00:00Z", true),
            (
                "sent",
                -10,
                "EXAMPLE MAIL 843",
                "2026-09-30T12:00:00Z",
                true,
            ),
            ("failed", -10, "EXAMPLE MAIL", "2026-10-01T12:00:00Z", false),
            ("pending", 10, "EXAMPLE MAIL", "2026-10-01T12:00:00Z", false),
            (
                "pending",
                -11,
                "EXAMPLE MAIL",
                "2026-10-01T12:00:00Z",
                false,
            ),
            (
                "pending",
                -10,
                "EXAMPLE MAILBOX",
                "2026-10-01T12:00:00Z",
                false,
            ),
            (
                "pending",
                -10,
                "EXAMPLE MAIL",
                "2026-09-21T12:00:00Z",
                false,
            ),
        ] {
            let transaction = serde_json::from_str(
                &serde_json::json!({
                    "id": Uuid::now_v7(), "accountId": Uuid::now_v7(),
                    "amount": amount, "status": status, "counterpartyName": merchant,
                    "createdAt": created_at, "kind": "creditCardTransaction"
                })
                .to_string(),
            )
            .unwrap();
            assert_eq!(
                match_charge(&transaction, Some("Example Mail"), 1000, date).is_some(),
                expected
            );
            // Without a payee to look for, the amount and date decide.
            assert_eq!(
                match_charge(&transaction, None, 1000, date).is_some(),
                expected || merchant == "EXAMPLE MAILBOX"
            );
        }
        let debit = serde_json::from_str(
            &serde_json::json!({
                "id": Uuid::now_v7(), "accountId": Uuid::now_v7(),
                "amount": -10, "status": "sent", "counterpartyName": "EXAMPLE MAIL",
                "createdAt": "2026-10-01T12:00:00Z", "kind": "debitCardTransaction"
            })
            .to_string(),
        )
        .unwrap();
        assert!(match_charge(&debit, Some("Example Mail"), 1000, date).is_some());
        assert!(match_charge(&debit, Some("   "), 1000, date).is_none());
    }

    fn card_charge(amount: i64, merchant: &str, note: Option<&str>) -> Transaction {
        serde_json::from_str(
            &serde_json::json!({
                "id": Uuid::now_v7(), "accountId": Uuid::now_v7(),
                "amount": amount, "status": "sent", "counterpartyName": merchant,
                "note": note, "createdAt": "2026-10-01T12:00:00Z", "kind": "debitCardTransaction"
            })
            .to_string(),
        )
        .unwrap()
    }

    fn pending_cost(project_id: Uuid, payee: &str, amount_cents: i64) -> costs::ProjectCost {
        let now = chrono::Utc::now();
        costs::ProjectCost {
            id: Uuid::now_v7(),
            project_id,
            occurred_on: NaiveDate::from_ymd_opt(2026, 10, 1).unwrap(),
            payee: payee.into(),
            description: "Synthetic charge".into(),
            amount_cents,
            currency: "USD".into(),
            amount_status: "confirmed".into(),
            billing_status: "unbilled".into(),
            receipt_document_id: Uuid::now_v7(),
            source_reference: None,
            matter_invoice_id: None,
            inserted_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn an_import_matches_only_a_charge_and_receipt_that_name_each_other_alone() {
        let (left, right) = (Uuid::now_v7(), Uuid::now_v7());
        let pending = [
            pending_cost(left, "Example Mail", 1_000),
            pending_cost(right, "Example Mail", 1_000),
            pending_cost(left, "Example Court", 2_000),
        ];
        let projects = [
            ("sample-left".to_string(), left),
            ("sample-right".to_string(), right),
        ];
        let mut failed = card_charge(-20, "EXAMPLE COURT", None);
        failed.status = "failed".into();
        let charges = [
            card_charge(-10, "EXAMPLE MAIL", None),
            card_charge(-10, "EXAMPLE MAIL", Some("sample-right")),
            card_charge(-20, "EXAMPLE COURT", None),
            failed,
        ];
        let [shared, coded, court, failed] = charges.each_ref().map(|charge| charge.id);
        let matches = import_matches(&charges, &pending, &projects);
        assert!(matches!(matches[&shared], ImportMatch::Ambiguous));
        // The note's project code narrows the charge to one receipt, which the shared charge also matches.
        assert!(matches!(matches[&coded], ImportMatch::Ambiguous));
        assert!(matches!(matches[&court], ImportMatch::Unique(cost) if cost.id == pending[2].id));
        assert!(!matches.contains_key(&failed));

        let alone = import_matches(&charges[1..2], &pending, &projects);
        assert!(matches!(alone[&coded], ImportMatch::Unique(cost) if cost.id == pending[1].id));
    }

    #[test]
    fn a_blank_payee_names_no_charge() {
        let date = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
        let charge = card_charge(-10, "EXAMPLE MAIL", None);
        assert_eq!(match_charge(&charge, Some(" - "), 1000, date), None);
        assert_eq!(match_charge(&charge, None, 1000, date), Some(date));
    }

    async fn api_state(db: store::application_store::ApplicationStore) -> ApiState {
        let app = crate::test_support::app_state(db).await;
        ApiState {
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

    #[tokio::test]
    async fn candidates_need_a_usd_receipt_on_a_firm_with_a_mercury_feed() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let firm = store::firms::firm_id_for_brand_key(&db, store::firms::CLOSED_BRAND_KEYS[0])
                .await
                .unwrap()
                .unwrap();
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "mercury receipt").await;
            let state = api_state(db).await;
            let date = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
            let mut receipt = ReceiptMetadata {
                amount_cents: 1_000,
                currency: "EUR".into(),
                payee: "Example Mail".into(),
                category: model::documents::ExpenseCategory::CertifiedMailAndPostage,
                description: None,
                journal_entry_id: None,
                transaction_id: None,
            };
            // A foreign-currency receipt has no card debit to match.
            assert!(candidates(&state, project.id, &receipt, date)
                .await
                .unwrap()
                .unwrap()
                .is_empty());
            receipt.currency = "USD".into();
            // An unknown matter, or a Firm without a Mercury read token, has no feed to search.
            assert!(candidates(&state, Uuid::now_v7(), &receipt, date)
                .await
                .unwrap()
                .is_none());
            assert!(candidates(&state, project.id, &receipt, date)
                .await
                .unwrap()
                .is_none());
        })
        .await;
    }

    fn charge(status: &str, amount: i64, merchant: &str, note: Option<&str>) -> Transaction {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(), "accountId": Uuid::now_v7(),
            "amount": amount, "status": status, "counterpartyName": merchant,
            "note": note, "createdAt": "2026-10-01T12:00:00Z", "kind": "debitCardTransaction"
        }))
        .unwrap()
    }

    fn cost(project_id: Uuid, payee: &str, amount_cents: i64) -> costs::ProjectCost {
        costs::ProjectCost {
            id: Uuid::now_v7(),
            project_id,
            occurred_on: NaiveDate::from_ymd_opt(2026, 10, 1).unwrap(),
            payee: payee.into(),
            description: "Filing fee".into(),
            amount_cents,
            currency: "USD".into(),
            amount_status: "confirmed".into(),
            billing_status: "unbilled".into(),
            receipt_document_id: Uuid::now_v7(),
            source_reference: None,
            matter_invoice_id: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn an_import_pairs_a_charge_only_with_the_one_receipt_it_identifies() {
        let (litigation, estate) = (Uuid::now_v7(), Uuid::now_v7());
        let projects = [
            ("lit-1".to_string(), litigation),
            ("est-2".to_string(), estate),
        ];
        let clerk = cost(litigation, "Clark County Clerk", 27_000);
        let courier = cost(estate, "Courier", 4_500);
        let twin_a = cost(litigation, "Notary", 1_000);
        let twin_b = cost(estate, "Notary", 1_000);
        let elsewhere = cost(litigation, "Records Office", 2_000);
        let pending = [clerk, courier, twin_a, twin_b, elsewhere];
        let unique = charge("sent", -270, "CLARK COUNTY CLERK", None);
        let coded = charge("sent", -45, "COURIER", Some("est-2 delivery"));
        let twins = charge("sent", -10, "NOTARY", None);
        let pending_charge = charge("pending", -270, "CLARK COUNTY CLERK", None);
        let wrong_matter = charge("sent", -20, "RECORDS OFFICE", Some("est-2"));
        let ids = [
            unique.id,
            coded.id,
            twins.id,
            pending_charge.id,
            wrong_matter.id,
        ];
        let matches = import_matches(
            &[unique, coded, twins, pending_charge, wrong_matter],
            &pending,
            &projects,
        );
        let [unique, coded, twins, pending_charge, wrong_matter] = ids;
        assert!(matches!(
            matches.get(&unique),
            Some(ImportMatch::Unique(cost)) if cost.payee == "Clark County Clerk"
        ));
        assert!(matches!(
            matches.get(&coded),
            Some(ImportMatch::Unique(cost)) if cost.project_id == estate
        ));
        assert!(matches!(matches.get(&twins), Some(ImportMatch::Ambiguous)));
        assert!(!matches.contains_key(&pending_charge));
        assert!(!matches.contains_key(&wrong_matter));
    }

    #[test]
    fn a_charge_needs_a_card_kind_a_date_and_a_named_payee() {
        let date = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
        let mut ach = charge("sent", -10, "EXAMPLE", None);
        ach.kind = Some("externalTransfer".into());
        assert!(match_charge(&ach, None, 1_000, date).is_none());
        let mut undated = charge("sent", -10, "EXAMPLE", None);
        undated.created_at = None;
        assert!(match_charge(&undated, None, 1_000, date).is_none());
        undated.posted_at = Some("2026-10-02T00:00:00Z".into());
        assert_eq!(
            match_charge(&undated, None, 1_000, date),
            NaiveDate::from_ymd_opt(2026, 10, 2)
        );
        let named = charge("sent", -10, "EXAMPLE", None);
        assert!(match_charge(&named, Some(" - "), 1_000, date).is_none());
    }

    #[tokio::test]
    async fn candidates_need_dollars_a_firm_and_its_mercury_token() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let receipt = |currency: &str| ReceiptMetadata {
                amount_cents: 1_000,
                currency: currency.into(),
                payee: "Example Mail".into(),
                category: model::documents::ExpenseCategory::CourtFilingFee,
                description: None,
                journal_entry_id: None,
                transaction_id: None,
            };
            let day = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
            let unattached = store::test_support::seed_project(&db, "no firm receipt").await;
            assert!(matches!(
                candidates(&state, unattached.id, &receipt("CAD"), day).await,
                Ok(Some(found)) if found.is_empty()
            ));
            assert!(matches!(
                candidates(&state, unattached.id, &receipt("USD"), day).await,
                Ok(None)
            ));
            let tag = Uuid::new_v4().simple().to_string();
            let (firm, admin) = store::test_support::seed_firm_with_new_brand(
                &db,
                &format!("mercury{}", &tag[..10]),
            )
            .await;
            let on_firm =
                store::test_support::seed_project_on_firm(&db, Some(firm), "firm receipt").await;
            assert!(matches!(
                candidates(&state, on_firm.id, &receipt("USD"), day).await,
                Ok(None)
            ));

            // A credential this process cannot open is a failure rather than
            // an empty feed.
            let kms = cloud::FakeKms::new("mercury-test");
            let put = firm_secrets::SecretPutRequest {
                actor_role: store::persons::Role::Admin,
                actor_person_id: Some(admin),
                firm_id: firm,
                provider: firm_secrets::IntegrationProvider::Mercury,
                kind: firm_secrets::IntegrationSecretKind::MercuryReadToken,
                value: "fixture-token",
            };
            firm_secrets::put(&db, put, &kms).await.unwrap();
            let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM firm_integration_secret")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(stored, 1);
            let sealed = candidates(&state, on_firm.id, &receipt("USD"), day).await;
            assert!(sealed.is_err());

            // Opened, the token asks Mercury over HTTPS. A feed that does not
            // answer is a failure too. The proxy stands where Mercury would.
            let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = format!("http://{}", proxy.local_addr().unwrap());
            let _proxied = crate::test_support::proxy_https(&address);
            let usd = receipt("USD");
            let asked = async {
                use tokio::io::AsyncReadExt as _;
                let (mut connection, _) = proxy.accept().await.unwrap();
                let mut line = [0_u8; 31];
                connection.read_exact(&mut line).await.unwrap();
                String::from_utf8_lossy(&line).into_owned()
            };
            let feed = feed_candidates(&state, firm, &kms, &usd, day, &mercury_search);
            let (unanswered, asked) = tokio::join!(feed, asked);
            assert!(unanswered.is_err());
            assert_eq!(asked, "CONNECT api.mercury.com:443 HTT");

            // The account the Firm's own token opens names the charge.
            let account = |token: &str| -> Result<Box<Search<'static>>, ()> {
                let search: Box<Search<'static>> = Box::new(|_, _, _| {
                    async { Ok(vec![charge("sent", -10, "Example Mail", None)]) }.boxed()
                });
                (token == "fixture-token").then_some(search).ok_or(())
            };
            let found = feed_candidates(&state, firm, &kms, &usd, day, &account).await;
            let found = found.unwrap().unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].payee, "Example Mail");
        })
        .await;
    }

    fn copy(transaction: &Transaction) -> Transaction {
        serde_json::from_value(serde_json::to_value(transaction).unwrap()).unwrap()
    }

    fn receipt(payee: &str) -> ReceiptMetadata {
        ReceiptMetadata {
            amount_cents: 1_000,
            currency: "USD".into(),
            payee: payee.into(),
            category: model::documents::ExpenseCategory::CourtFilingFee,
            description: None,
            journal_entry_id: None,
            transaction_id: None,
        }
    }

    #[tokio::test]
    async fn a_receipt_matches_the_named_charge_or_falls_back_to_every_charge_in_the_window() {
        let day = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
        let named = charge("sent", -10, "Example Mail", None);
        let searches = std::sync::Mutex::new(Vec::new());
        let found = matching_charges(&receipt(" Example Mail "), day, &|start, end, payee| {
            searches.lock().unwrap().push((start, end, payee));
            let rows = vec![
                copy(&named),
                copy(&named),
                charge("sent", -11, "Example Mail", None),
            ];
            async move { Ok(rows) }.boxed()
        })
        .await
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, named.id);
        assert_eq!(found[0].payee, "Example Mail");
        assert_eq!(found[0].occurred_on, day);
        assert_eq!(
            *searches.lock().unwrap(),
            vec![(
                NaiveDate::from_ymd_opt(2026, 9, 28).unwrap(),
                NaiveDate::from_ymd_opt(2026, 10, 4).unwrap(),
                "Example Mail".to_owned()
            )]
        );

        let processor = charge("pending", -10, "Processor Placeholder", None);
        let unnamed: Transaction = serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(), "accountId": Uuid::now_v7(), "amount": -10,
            "status": "sent", "createdAt": "2026-10-02T12:00:00Z", "kind": "creditCardTransaction"
        }))
        .unwrap();
        let payees = std::sync::Mutex::new(Vec::new());
        let mut found = matching_charges(&receipt("Example Court"), day, &|_, _, payee| {
            let rows = if payee.is_empty() {
                vec![copy(&processor), copy(&unnamed)]
            } else {
                Vec::new()
            };
            payees.lock().unwrap().push(payee);
            async move { Ok(rows) }.boxed()
        })
        .await
        .unwrap();
        assert_eq!(
            *payees.lock().unwrap(),
            vec!["Example Court".to_owned(), String::new()]
        );
        found.sort_by_key(|candidate| candidate.payee.clone());
        let payees: Vec<_> = found
            .iter()
            .map(|candidate| candidate.payee.as_str())
            .collect();
        assert_eq!(payees, ["Example Court", "Processor Placeholder"]);
        assert_eq!(found[1].status, "pending");
    }

    #[tokio::test]
    async fn a_failed_search_or_an_unbounded_window_finds_nothing() {
        let day = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
        let receipt = receipt("Example Mail");
        let failed = matching_charges(&receipt, day, &|_, _, _| async { Err(()) }.boxed());
        assert!(failed.await.is_err());
        let blank_failed = matching_charges(&receipt, day, &|_, _, payee| {
            async move { (!payee.is_empty()).then(Vec::new).ok_or(()) }.boxed()
        });
        assert!(blank_failed.await.is_err());
        let quiet = |_, _, _| async { Ok(Vec::new()) }.boxed();
        let none = matching_charges(&receipt, day, &quiet).await;
        assert!(none.unwrap().is_empty());
        let edge = matching_charges(&receipt, NaiveDate::MIN, &quiet).await;
        assert!(edge.is_err());
    }
}
