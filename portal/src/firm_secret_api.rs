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
    self, IntegrationProvider::Stripe, IntegrationSecretKind, SecretPutRequest, SecretStoreError,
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

/// A CI session's scope never reaches a Firm's secrets.
fn unscoped(session: &crate::SessionData) -> Result<(), ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

async fn authorize(
    state: &ApiState,
    session: &crate::SessionData,
    id: Uuid,
) -> Result<(), ApiError> {
    unscoped(session)?;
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

#[derive(Clone, Copy)]
pub(crate) enum TokenProvider {
    Notion,
    Slack,
}

impl TokenProvider {
    fn kind(self) -> IntegrationSecretKind {
        match self {
            Self::Notion => IntegrationSecretKind::NotionToken,
            Self::Slack => IntegrationSecretKind::SlackBotToken,
        }
    }
}

pub(crate) async fn token_status(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
    Extension(provider): Extension<TokenProvider>,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorize(&state, &session, id).await?;
    let kind = provider.kind();
    let active = match firm_secrets::metadata_for_firm(
        &state.application_store,
        session.role,
        session.person_id,
        id,
        kind.provider(),
        kind,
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

pub(crate) async fn set_token(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
    Extension(provider): Extension<TokenProvider>,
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
        .ok_or_else(|| ApiError::MalformedBody("Supply a nonempty token as UTF-8".into()))?;
    if matches!(provider, TokenProvider::Slack) {
        let bot_token = value
            .strip_prefix("xoxb-")
            .or_else(|| value.strip_prefix("xoxe.xoxb-"));
        if !bot_token.is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_graphic())
        }) {
            return Err(ApiError::MalformedBody("Supply a Slack bot token".into()));
        }
    }
    let kind = provider.kind();
    firm_secrets::put(
        &state.application_store,
        SecretPutRequest {
            firm_id: id,
            provider: kind.provider(),
            kind,
            actor_role: session.role,
            actor_person_id: session.person_id,
            value,
        },
        kms.as_ref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn delete_token(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
    Extension(provider): Extension<TokenProvider>,
) -> Result<StatusCode, ApiError> {
    authorize(&state, &session, id).await?;
    let kind = provider.kind();
    firm_secrets::revoke(
        &state.application_store,
        session.role,
        session.person_id,
        id,
        kind.provider(),
        kind,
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
    unscoped(&session)?;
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
    unscoped(&session)?;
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

    async fn token_metadata(
        response: axum::response::Response,
        tokens: [&str; 2],
    ) -> serde_json::Value {
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for token in tokens {
            assert!(!text.contains(token));
        }
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn token_routes_report_preflight_and_rotate_only_for_the_owning_firm() {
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
            for (provider, initial, replacement) in [
                (
                    "notion",
                    "fixture-token-initial",
                    "fixture-token-replacement",
                ),
                ("slack", "xoxb-1", "xoxe.xoxb-2"),
            ] {
                let request =
                    async |app: &axum::Router, method: &str, id, person, body: &'static str| {
                        let mut session =
                            crate::SessionData::fresh("synthetic-subject", Role::Admin);
                        session.person_id = Some(person);
                        session.source = crate::session::SessionSource::Cli;
                        app.clone()
                            .oneshot(
                                Request::builder()
                                    .method(method)
                                    .uri(format!("/app/api/firms/{id}/secrets/{provider}"))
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
                let metadata = |response| token_metadata(response, [initial, replacement]);

                let status = metadata(request(&unconfigured, "GET", firm, admin, "").await).await;
                assert_eq!(
                    status,
                    serde_json::json!({"runtime_kms_configured": false, "active": null})
                );
                assert_eq!(
                    request(&unconfigured, "PUT", firm, admin, initial)
                        .await
                        .status(),
                    StatusCode::BAD_REQUEST
                );
                for method in ["GET", "PUT", "DELETE"] {
                    assert_eq!(
                        request(&configured, method, other, admin, initial)
                            .await
                            .status(),
                        StatusCode::NOT_FOUND
                    );
                }
                if provider == "slack" {
                    assert_eq!(
                        request(&configured, "PUT", firm, admin, "xoxp-3")
                            .await
                            .status(),
                        StatusCode::BAD_REQUEST
                    );
                }
                for (token, version) in [(initial, 1), (replacement, 2)] {
                    assert_eq!(
                        request(&configured, "PUT", firm, admin, token)
                            .await
                            .status(),
                        StatusCode::NO_CONTENT
                    );
                    let current =
                        metadata(request(&configured, "GET", firm, admin, "").await).await;
                    assert_eq!(current["active"]["version"], version);
                    assert_eq!(current["runtime_kms_configured"], true);
                }
                let untouched =
                    metadata(request(&configured, "GET", other, other_admin, "").await).await;
                assert!(untouched["active"].is_null());
                assert_eq!(
                    request(&configured, "DELETE", firm, admin, "")
                        .await
                        .status(),
                    StatusCode::NO_CONTENT
                );
                let revoked = metadata(request(&configured, "GET", firm, admin, "").await).await;
                assert!(revoked["active"].is_null());
            }
        })
        .await;
    }

    /// A Stripe key whose stored mode Navigator does not know is an error, and a
    /// refusal the administrator can act on says so.
    #[tokio::test]
    async fn an_unknown_stored_mode_is_an_error_and_a_store_refusal_keeps_its_meaning() {
        let refused = ApiError::from(SecretStoreError::ForgejoWorkloadIdentity);
        assert!(matches!(refused, ApiError::MalformedBody(message) if message.contains("Forgejo")));
        let hidden = ApiError::from(SecretStoreError::NotAuthorized);
        assert!(matches!(hidden, ApiError::NotFound));
        let mismatched = ApiError::from(SecretStoreError::InvalidStripeKey);
        assert!(
            matches!(mismatched, ApiError::MalformedBody(message) if message.contains("Stripe key"))
        );
        let lost = ApiError::from(SecretStoreError::Postgres);
        assert!(matches!(lost, ApiError::Db(_)));
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "sample-mode").await;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let mut session = crate::SessionData::fresh("synthetic-subject", Role::Admin);
            session.person_id = Some(admin);
            let kms = cloud::FakeKms::new("fixture-key");
            for (provider, kind, value) in [
                (
                    firm_secrets::IntegrationProvider::Notion,
                    firm_secrets::IntegrationSecretKind::NotionToken,
                    "fixture-token".to_owned(),
                ),
                (
                    firm_secrets::IntegrationProvider::Stripe,
                    firm_secrets::IntegrationSecretKind::StripeOperatingAppKey,
                    ["sk_test_", "SyntheticMode"].concat(),
                ),
            ] {
                let put = firm_secrets::SecretPutRequest {
                    actor_role: Role::Admin,
                    actor_person_id: Some(admin),
                    firm_id: firm,
                    provider,
                    kind,
                    value: &value,
                };
                std::env::set_var("NAVIGATOR_STAGING", "true");
                firm_secrets::put(&db, put, &kms).await.unwrap();
            }
            let listed = || {
                list(
                    State(state.clone()),
                    AdminSession(session.clone()),
                    Path(firm),
                )
            };
            assert_eq!(listed().await.unwrap().0.keys.len(), 1);
            let constraints: Vec<String> = sqlx::query_scalar(
                "SELECT conname::text FROM pg_constraint
                 WHERE conrelid='firm_integration_secret'::regclass AND contype='c'",
            )
            .fetch_all(pg.pool())
            .await
            .unwrap();
            for name in constraints {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE firm_integration_secret DROP CONSTRAINT {name}"
                )))
                .execute(pg.pool())
                .await
                .unwrap();
            }
            sqlx::query("UPDATE firm_integration_secret SET stripe_mode='synthetic'")
                .execute(pg.pool())
                .await
                .unwrap();
            let unknown = listed().await.err().unwrap();
            assert!(matches!(unknown, ApiError::Db(message) if message.contains("Stripe mode")));
        })
        .await;
    }

    /// A scoped session never reaches Firm credentials, a blank value is
    /// refused, and an unreadable store never reads as "not configured".
    #[tokio::test]
    async fn firm_credentials_refuse_scoped_sessions_blank_values_and_failed_reads() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "sample-scoped").await;
            let state = crate::expense_forms::tests::api_state(db).await;
            let kms: Arc<dyn cloud::RuntimeKms> = Arc::new(cloud::FakeKms::new("fixture-key"));
            let mut session = crate::SessionData::fresh("synthetic-subject", Role::Admin);
            session.person_id = Some(admin);
            let mut scoped = session.clone();
            scoped.scope = Some(crate::session::SessionScope::Document(
                crate::session::DocumentScope {
                    project_id: Uuid::new_v4(),
                    project_code: "synthetic".into(),
                },
            ));
            let blank = |session: &crate::SessionData, body: &'static [u8]| {
                set_token(
                    State(state.clone()),
                    AdminSession(session.clone()),
                    Path(firm),
                    Extension(TokenProvider::Notion),
                    Extension(kms.clone()),
                    Bytes::from_static(body),
                )
            };
            let listed = |session: &crate::SessionData| {
                list(
                    State(state.clone()),
                    AdminSession(session.clone()),
                    Path(firm),
                )
            };
            assert!(matches!(listed(&scoped).await, Err(ApiError::Forbidden)));
            let mode = firm_secrets::stripe_mode().unwrap();
            let slot = || Path((firm, Account::Operating, KeyKind::Secret, mode));
            let stored = set(
                State(state.clone()),
                AdminSession(scoped.clone()),
                slot(),
                Extension(kms.clone()),
                Bytes::from_static(b"fixture"),
            );
            assert!(matches!(stored.await, Err(ApiError::Forbidden)));
            let removed = delete(State(state.clone()), AdminSession(scoped.clone()), slot());
            assert!(matches!(removed.await, Err(ApiError::Forbidden)));
            assert!(matches!(
                blank(&scoped, b"fixture").await,
                Err(ApiError::Forbidden)
            ));
            for body in [b" ".as_slice(), b"\xff\xfe"] {
                assert!(matches!(
                    blank(&session, body).await,
                    Err(ApiError::MalformedBody(_))
                ));
            }
            for table in ["person_firm_role", "firm_integration_secret"] {
                store::test_support::hide_table(&pg, table).await;
                let unread = listed(&session).await;
                store::test_support::restore_table(&pg, table).await;
                assert!(matches!(unread, Err(ApiError::Db(_))));
            }
            let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM firm_integration_secret")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(stored, 0);
        })
        .await;
    }

    /// A scoped session writes nothing, and a lost credential table is an
    /// error rather than an unset credential.
    #[tokio::test]
    async fn a_scoped_session_changes_no_key_and_a_lost_table_is_not_an_unset_token() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "sample-status").await;
            let state = crate::expense_forms::tests::api_state(db).await;
            let kms: Arc<dyn cloud::RuntimeKms> = Arc::new(cloud::FakeKms::new("fixture-key"));
            let mut session = crate::SessionData::fresh("synthetic-subject", Role::Admin);
            session.person_id = Some(admin);
            let status = || {
                token_status(
                    State(state.clone()),
                    AdminSession(session.clone()),
                    Path(firm),
                    Extension(TokenProvider::Notion),
                    Extension(kms.clone()),
                )
            };
            assert!(status().await.unwrap().0["active"].is_null());
            store::test_support::hide_table(&pg, "firm_integration_secret").await;
            let lost = status().await;
            store::test_support::restore_table(&pg, "firm_integration_secret").await;
            assert!(matches!(lost, Err(ApiError::Db(_))));

            let mut scoped = session.clone();
            scoped.scope = Some(crate::session::SessionScope::Document(
                crate::session::DocumentScope {
                    project_id: Uuid::new_v4(),
                    project_code: "synthetic".into(),
                },
            ));
            let slot = (firm, Account::Operating, KeyKind::Secret, Mode::Sandbox);
            let written = set(
                State(state.clone()),
                AdminSession(scoped.clone()),
                Path(slot),
                Extension(kms.clone()),
                Bytes::from_static(b"fixture"),
            )
            .await;
            assert!(matches!(written, Err(ApiError::Forbidden)));
            let revoked = delete(State(state.clone()), AdminSession(scoped), Path(slot)).await;
            assert!(matches!(revoked, Err(ApiError::Forbidden)));
        })
        .await;
    }
}
