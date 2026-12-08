//! Match a Project receipt against the owning Firm's read-only Mercury feed.

use chrono::{Days, NaiveDate};
use cloud::mercury::Transaction;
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
    let credential = match firm_secrets::resolve_firm_credential(
        &state.application_store,
        firm,
        firm_secrets::IntegrationProvider::Mercury,
        firm_secrets::IntegrationSecretKind::MercuryReadToken,
        kms.as_ref(),
    )
    .await
    {
        Ok(credential) => credential,
        Err(firm_secrets::SecretStoreError::NotConfigured { .. }) => return Ok(None),
        Err(_) => return Err(()),
    };
    let client =
        cloud::mercury::Mercury::new(credential.expose_for_provider_call()).map_err(|_| ())?;
    let start = occurred_on
        .checked_sub_days(Days::new(WINDOW_DAYS))
        .ok_or(())?;
    let end = occurred_on
        .checked_add_days(Days::new(WINDOW_DAYS))
        .ok_or(())?;
    let mut charges = client
        .search_receipt_charges(start, end, receipt.payee.trim())
        .await
        .map_err(|_| ())?;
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
        charges = client
            .search_receipt_charges(start, end, "")
            .await
            .map_err(|_| ())?;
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
    Ok(Some(matches))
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
}
