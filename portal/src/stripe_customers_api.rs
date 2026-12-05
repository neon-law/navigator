//! Firm-owned Stripe Customer reconciliation and Person identity synchronization.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    extract::{Path, State},
    response::IntoResponse,
    Extension, Json,
};
use billing::stripe::{Customer, StripeInvoiceClient};
use serde::Serialize;
use store::{
    application_store::ApplicationStore,
    firm_secrets::{self, IntegrationSecretKind, TrustRoute},
    postgres::PostgresDb,
    stripe_customers::{self, LinkedCustomer},
};
use uuid::Uuid;

use crate::{
    api::{AdminSession, ApiError, ApiState},
    project_billing_api::{self as billing_api, InvoiceGenerationError},
};

async fn account_key(
    store: &ApplicationStore,
    kms: &dyn cloud::RuntimeKms,
    firm: Uuid,
    route: Option<&TrustRoute>,
) -> Result<Option<firm_secrets::ResolvedCredential>, InvoiceGenerationError> {
    let kind = route.map_or(
        IntegrationSecretKind::StripeOperatingAppKey,
        TrustRoute::credential_kind,
    );
    billing_api::stripe_credential(store, kms, firm, kind).await
}

pub(crate) async fn ensure_customer(
    pg: &PostgresDb,
    stripe: &StripeInvoiceClient<'_>,
    firm: Uuid,
    account: &str,
    person: Uuid,
) -> Result<String, InvoiceGenerationError> {
    let identity = stripe_customers::lock_identity(pg, firm, account, person)
        .await
        .map_err(|_| InvoiceGenerationError::CustomerStore)?;
    let key = format!(
        "{firm}/{account}/{person}/{}/customer",
        identity.customer.as_deref().unwrap_or("first")
    );
    let customer = stripe
        .ensure_customer(
            identity.customer.as_deref(),
            &key,
            (person, &identity.name, &identity.email),
        )
        .await?;
    if identity.customer.as_deref() != Some(customer.as_str()) {
        identity
            .save(&customer)
            .await
            .map_err(|_| InvoiceGenerationError::CustomerStore)?;
    }
    Ok(customer)
}

/// A Person edit uses the verified account and existing Customer mapping.
/// A provider failure leaves the saved Person authoritative and observable in reconciliation.
pub(crate) async fn sync_linked(store: &ApplicationStore, person: Uuid) {
    let Ok(pg) = billing_api::postgres_db().await else {
        return;
    };
    let Ok(accounts) = stripe_customers::linked_accounts(&pg, person).await else {
        tracing::warn!("could not read linked Stripe Customer accounts");
        return;
    };
    if accounts.is_empty() {
        return;
    }
    let kms = crate::integrations::runtime_kms_from_env().await;
    let mut failed = 0;
    for (firm, account) in accounts {
        if sync_account(store, &pg, kms.as_ref(), firm, &account, person)
            .await
            .is_err()
        {
            failed += 1;
        }
    }
    if failed != 0 {
        tracing::warn!(failed, "Stripe Customer identity needs reconciliation");
    }
}

async fn sync_account(
    store: &ApplicationStore,
    pg: &PostgresDb,
    kms: &dyn cloud::RuntimeKms,
    firm: Uuid,
    account: &str,
    person: Uuid,
) -> Result<(), InvoiceGenerationError> {
    let routes = firm_secrets::firm_trust_routes(firm)
        .map_err(|_| InvoiceGenerationError::StripeUnavailable)?;
    let route = routes.iter().find(|route| route.account == account);
    let key = account_key(store, kms, firm, route)
        .await?
        .ok_or(InvoiceGenerationError::StripeUnavailable)?;
    let stripe = billing_api::stripe_client(&key, route).await?;
    if stripe.account_id().await? != account {
        return Err(InvoiceGenerationError::StripeUnavailable);
    }
    let identity = stripe_customers::lock_identity(pg, firm, account, person)
        .await
        .map_err(|_| InvoiceGenerationError::CustomerStore)?;
    let customer = identity
        .customer
        .clone()
        .ok_or(InvoiceGenerationError::CustomerStore)?;
    stripe
        .sync_customer(&customer, (person, &identity.name, &identity.email))
        .await?;
    identity
        .save(&customer)
        .await
        .map_err(|_| InvoiceGenerationError::CustomerStore)?;
    Ok(())
}

#[derive(Debug, Serialize)]
struct AccountReport {
    account: String,
    customers_without_person: Vec<String>,
    people_with_drift: Vec<Uuid>,
    duplicate_email_groups: Vec<Vec<String>>,
}

fn compare_account(
    account: String,
    linked: &[LinkedCustomer],
    customers: &[Customer],
) -> AccountReport {
    let expected: BTreeMap<_, _> = linked
        .iter()
        .map(|row| (row.customer.as_str(), row))
        .collect();
    let actual: BTreeMap<_, _> = customers.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut by_email: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for customer in customers {
        if let Some(email) = customer
            .email
            .as_ref()
            .filter(|email| !email.trim().is_empty())
        {
            by_email
                .entry(email.trim().to_lowercase())
                .or_default()
                .push(customer.id.clone());
        }
    }
    AccountReport {
        account,
        customers_without_person: actual
            .keys()
            .filter(|id| !expected.contains_key(*id))
            .map(|id| (*id).to_owned())
            .collect(),
        people_with_drift: linked
            .iter()
            .filter(|binding| {
                actual
                    .get(binding.customer.as_str())
                    .is_none_or(|customer| {
                        customer.person_id() != Some(binding.person)
                            || customer.name.as_deref() != Some(binding.name.as_str())
                            || customer.email.as_deref() != Some(binding.email.as_str())
                    })
            })
            .map(|binding| binding.person)
            .collect(),
        duplicate_email_groups: by_email
            .into_values()
            .filter_map(|mut group| {
                (group.len() > 1).then(|| {
                    group.sort_unstable();
                    group
                })
            })
            .collect(),
    }
}

/// Read Customer data using only the selected Firm's authorized Stripe accounts.
pub(crate) async fn reconcile(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    Path(firm): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    crate::api::require_firm_administration(&state.application_store, &session, firm).await?;
    let unavailable = || ApiError::Db("Firm Stripe Customer reconciliation unavailable".into());
    let pg = billing_api::postgres_db()
        .await
        .map_err(|_| unavailable())?;
    let routes = firm_secrets::firm_trust_routes(firm).map_err(|_| unavailable())?;
    let mut reports = Vec::new();
    let mut checked = std::collections::HashSet::new();
    for route in routes.iter().map(Some).chain(std::iter::once(None)) {
        let key = account_key(&state.application_store, kms.as_ref(), firm, route)
            .await
            .map_err(|_| unavailable())?;
        let Some(key) = key else {
            if route.is_some() {
                return Err(unavailable());
            }
            continue;
        };
        let stripe = billing_api::stripe_client(&key, route)
            .await
            .map_err(|_| unavailable())?;
        let account = stripe.account_id().await.map_err(|_| unavailable())?;
        if !checked.insert(account.clone()) {
            continue;
        }
        let expected = stripe_customers::firm_account_customers(&pg, firm, &account)
            .await
            .map_err(|_| unavailable())?;
        let customers = stripe.list_customers().await.map_err(|_| unavailable())?;
        reports.push(compare_account(account, &expected, &customers));
    }
    let stored = stripe_customers::firm_accounts(&pg, firm)
        .await
        .map_err(|_| unavailable())?;
    let unavailable_accounts = stored
        .into_iter()
        .filter(|account| !checked.contains(account))
        .collect::<Vec<_>>();
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(serde_json::json!({
            "accounts": reports,
            "unavailable_accounts": unavailable_accounts,
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reconciliation_reports_account_local_orphans_drift_and_duplicate_mailboxes() {
        let person = Uuid::new_v4();
        let linked = [LinkedCustomer {
            person,
            customer: "cus_Managed".into(),
            name: "Sample Person".into(),
            email: "new@example.test".into(),
        }];
        let customers: Vec<Customer> = serde_json::from_value(json!([
            {"id":"cus_Managed", "livemode":false, "name":"Sample Person", "email":"old@example.test","metadata":{"navigator_person_id":person}},
            {"id":"cus_Manual", "livemode":false, "name":"Manual", "email":"Old@example.test"}
        ])).unwrap();
        let report = compare_account("acct_First".into(), &linked, &customers);
        assert_eq!(report.customers_without_person, ["cus_Manual"]);
        assert_eq!(report.people_with_drift, [person]);
        assert_eq!(
            report.duplicate_email_groups,
            [vec!["cus_Managed", "cus_Manual"]]
        );
        assert!(compare_account("acct_Second".into(), &[], &[])
            .duplicate_email_groups
            .is_empty());
    }
}
