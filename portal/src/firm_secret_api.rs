//! The CLI manages provider credentials through the same Firm capability and KMS as settings.
use std::sync::Arc;

use crate::api::{AdminSession, ApiError, ApiState};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    Extension, Json,
};
use model::stripe_keys::{Account, Directory, KeyKind, KeyMetadata, Mode};
use store::firm_capability::{FirmCapability, FirmCapabilityDecision};
use store::firm_secrets::{
    self,
    IntegrationProvider::{Notion, Stripe},
    IntegrationSecretKind, SecretPutRequest, SecretStoreError,
};
use uuid::Uuid;

impl From<SecretStoreError> for ApiError {
    fn from(error: SecretStoreError) -> Self {
        match error {
            SecretStoreError::NotAuthorized | SecretStoreError::NotConfigured { .. } => {
                ApiError::NotFound
            }
            SecretStoreError::ForgejoWorkloadIdentity => ApiError::MalformedBody(error.to_string()),
            SecretStoreError::InvalidStripeKey => ApiError::MalformedBody(
                "Stripe key does not match its kind or deployment mode".into(),
            ),
            _ => ApiError::Db("Firm credential storage unavailable".into()),
        }
    }
}

pub(crate) async fn list(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
) -> Result<Json<Directory>, ApiError> {
    authorize(&state, &session, id).await?;
    let rows = firm_secrets::list_metadata_for_firm(
        &state.application_store,
        session.role,
        session.person_id,
        id,
    )
    .await?;
    let mut keys = Vec::new();
    for row in rows {
        if let Some((account, kind)) = row.kind.stripe_slot() {
            let mode = row
                .stripe_mode
                .as_deref()
                .map(str::parse)
                .transpose()
                .map_err(|_| ApiError::Db("Invalid stored Stripe mode".into()))?;
            keys.push(KeyMetadata {
                account,
                kind,
                mode,
                updated_at: row.updated_at,
            });
        }
    }
    Ok(Json(Directory {
        mode: firm_secrets::stripe_mode()?,
        keys,
    }))
}

async fn authorize(
    state: &ApiState,
    session: &crate::SessionData,
    id: Uuid,
) -> Result<(), ApiError> {
    if session.scope.is_some() || session.viewing_as_dri.is_some() {
        return Err(ApiError::Forbidden);
    }
    if FirmCapability::ManageIntegrationSecrets
        .resolve(
            &state.application_store,
            session.role,
            session.person_id,
            id,
        )
        .await
        .map_err(|_| ApiError::Db("Firm capability unavailable".into()))?
        != FirmCapabilityDecision::Allowed
    {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

pub(crate) async fn notion_status(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorize(&state, &session, id).await?;
    let active = match firm_secrets::metadata_for_firm(
        &state.application_store,
        session.role,
        session.person_id,
        id,
        Notion,
        IntegrationSecretKind::NotionToken,
    )
    .await
    {
        Ok(row) => serde_json::json!({"version": row.version, "updated_at": row.updated_at}),
        Err(SecretStoreError::NotConfigured { .. }) => serde_json::Value::Null,
        Err(error) => return Err(error.into()),
    };
    Ok(Json(
        serde_json::json!({"runtime_kms_configured": kms.is_configured(), "active": active}),
    ))
}

pub(crate) async fn set_notion(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    authorize(&state, &session, id).await?;
    if !kms.is_configured() {
        return Err(ApiError::MalformedBody(
            "Configure the deployment runtime encryption key first".into(),
        ));
    }
    let value = std::str::from_utf8(&body)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApiError::MalformedBody("Supply a nonempty Notion token as UTF-8".into()))?;
    firm_secrets::put(
        &state.application_store,
        SecretPutRequest {
            firm_id: id,
            provider: Notion,
            kind: IntegrationSecretKind::NotionToken,
            actor_role: session.role,
            actor_person_id: session.person_id,
            value,
        },
        kms.as_ref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn delete_notion(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    authorize(&state, &session, id).await?;
    firm_secrets::revoke(
        &state.application_store,
        session.role,
        session.person_id,
        id,
        Notion,
        IntegrationSecretKind::NotionToken,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn check_mode(mode: Mode) -> Result<(), ApiError> {
    if firm_secrets::stripe_mode()? != mode {
        return Err(ApiError::MalformedBody(
            "Stripe mode does not match the deployment".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn set(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path((id, account, kind, mode)): Path<(Uuid, Account, KeyKind, Mode)>,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    check_mode(mode)?;
    let value = std::str::from_utf8(&body)
        .ok()
        .filter(|value| mode.accepts(kind, value))
        .ok_or_else(|| ApiError::from(SecretStoreError::InvalidStripeKey))?;
    firm_secrets::put(
        &state.application_store,
        SecretPutRequest {
            firm_id: id,
            provider: Stripe,
            kind: IntegrationSecretKind::stripe(account, kind),
            actor_role: session.role,
            actor_person_id: session.person_id,
            value,
        },
        kms.as_ref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn delete(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path((id, account, kind, mode)): Path<(Uuid, Account, KeyKind, Mode)>,
) -> Result<StatusCode, ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    check_mode(mode)?;
    firm_secrets::revoke_stripe(
        &state.application_store,
        session.role,
        session.person_id,
        id,
        account,
        kind,
        mode,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{to_bytes, Body},
        http::{header, Request},
    };
    use store::{application_store::ApplicationStore, persons::Role};
    use tower::ServiceExt as _;

    use super::*;

    #[tokio::test]
    async fn notion_route_reports_preflight_and_rotates_only_for_the_owning_firm() {
        store::test_support::with_required_postgres(async {
            let application_store = ApplicationStore::uninitialized();
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&application_store, "sample-a").await;
            let (other, other_admin) =
                store::test_support::seed_firm_with_new_brand(&application_store, "sample-b").await;
            let mut state = crate::test_support::app_state(application_store).await;
            state.policy = crate::policy::PolicyClient::embedded().unwrap();
            let sessions = state.sessions.clone();
            let unconfigured = crate::router(state.clone());
            state.runtime_kms = Arc::new(cloud::FakeKms::new("fixture-key"));
            let configured = crate::router(state);
            let request =
                async |app: &axum::Router, method: &str, id, person, body: &'static str| {
                    let mut session = crate::SessionData::fresh("synthetic-subject", Role::Admin);
                    session.person_id = Some(person);
                    session.source = crate::session::SessionSource::Cli;
                    app.clone()
                        .oneshot(
                            Request::builder()
                                .method(method)
                                .uri(format!("/app/api/firms/{id}/secrets/notion"))
                                .header(
                                    header::AUTHORIZATION,
                                    format!("Bearer {}", sessions.encode(&session)),
                                )
                                .body(Body::from(body))
                                .unwrap(),
                        )
                        .await
                        .unwrap()
                };
            let metadata = async |response: axum::response::Response| -> serde_json::Value {
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
                assert!(!String::from_utf8_lossy(&bytes).contains("fixture-token"));
                serde_json::from_slice(&bytes).unwrap()
            };

            let status = metadata(request(&unconfigured, "GET", firm, admin, "").await).await;
            assert_eq!(
                status,
                serde_json::json!({"runtime_kms_configured": false, "active": null})
            );
            assert!(!request(&unconfigured, "PUT", firm, admin, "fixture-token")
                .await
                .status()
                .is_success());
            for method in ["GET", "PUT", "DELETE"] {
                assert_eq!(
                    request(&configured, method, other, admin, "fixture-token")
                        .await
                        .status(),
                    StatusCode::NOT_FOUND
                );
            }
            for (token, version) in [
                ("fixture-token-initial", 1),
                ("fixture-token-replacement", 2),
            ] {
                assert_eq!(
                    request(&configured, "PUT", firm, admin, token)
                        .await
                        .status(),
                    StatusCode::NO_CONTENT
                );
                let current = metadata(request(&configured, "GET", firm, admin, "").await).await;
                assert_eq!(current["active"]["version"], version);
                assert_eq!(current["runtime_kms_configured"], true);
            }
            let untouched =
                metadata(request(&configured, "GET", other, other_admin, "").await).await;
            assert!(untouched["active"].is_null());
        })
        .await;
    }
}
