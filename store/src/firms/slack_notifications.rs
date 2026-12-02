//! Scheduled Slack notifications use the receiving Firm's preferences.

use serde::Deserialize;
use uuid::Uuid;

use super::{FirmError, Role};
use crate::application_store::ApplicationStore;
use crate::firm_capability::{FirmCapability, FirmCapabilityDecision};
use crate::postgres::tenancy::TenancyError;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SlackNotification {
    ProjectUpdates,
    NotationReset,
    ProfitDigest,
}

impl SlackNotification {
    fn column(self) -> &'static str {
        match self {
            Self::ProjectUpdates => "slack_project_updates",
            Self::NotationReset => "slack_notation_reset",
            Self::ProfitDigest => "slack_profit_digest",
        }
    }

    /// Read this preference from the current Firm before delivery.
    pub async fn enabled(
        self,
        application_store: &ApplicationStore,
        firm_id: Uuid,
    ) -> Result<bool, FirmError> {
        let pg = application_store
            .postgres()
            .await
            .map_err(TenancyError::from)?;
        let mut query = sqlx::QueryBuilder::new("SELECT ");
        query
            .push(self.column())
            .push(" FROM firm WHERE id=")
            .push_bind(firm_id);
        Ok(query
            .build_query_scalar()
            .fetch_optional(pg.pool())
            .await?
            .unwrap_or(false))
    }

    /// Change one preference on a Firm with a connected Slack bot.
    pub async fn set(
        self,
        application_store: &ApplicationStore,
        actor_role: Role,
        actor_person_id: Option<Uuid>,
        firm_id: Uuid,
        enabled: bool,
    ) -> Result<(), FirmError> {
        match FirmCapability::ManageSlackNotifications
            .resolve(application_store, actor_role, actor_person_id, firm_id)
            .await?
        {
            FirmCapabilityDecision::Allowed => {}
            FirmCapabilityDecision::Forbidden => return Err(FirmError::NotAuthorized),
            FirmCapabilityDecision::FirmNotFound => return Err(FirmError::NoSuchFirm(firm_id)),
        }
        let pg = application_store
            .postgres()
            .await
            .map_err(TenancyError::from)?;
        let mut query = sqlx::QueryBuilder::new("UPDATE firm SET ");
        query
            .push(self.column())
            .push("=")
            .push_bind(enabled)
            .push(",updated_at=now() WHERE id=")
            .push_bind(firm_id)
            .push(" AND EXISTS (SELECT 1 FROM firm_integration_secret WHERE firm_id=")
            .push_bind(firm_id)
            .push(" AND provider='slack' AND kind='slack_bot_token' AND status='active')");
        let result = query.build().execute(pg.pool()).await?;
        if result.rows_affected() == 0 {
            return Err(FirmError::NotAuthorized);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firm_secrets::{self, IntegrationProvider, IntegrationSecretKind, SecretPutRequest};
    use crate::test_support::{seed_firm_with_new_brand, with_postgres};

    #[tokio::test]
    async fn defaults_and_writes_are_scoped_to_the_connected_firm() {
        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm, admin) = seed_firm_with_new_brand(&db, "neon").await;
            let (other_firm, other_admin) = seed_firm_with_new_brand(&db, "vesta").await;
            use SlackNotification::{NotationReset, ProfitDigest, ProjectUpdates};
            assert!(ProjectUpdates.enabled(&db, firm).await.unwrap());
            assert!(!NotationReset.enabled(&db, firm).await.unwrap());
            assert!(!ProfitDigest.enabled(&db, firm).await.unwrap());
            assert!(matches!(
                ProjectUpdates
                    .set(&db, Role::Owner, None, firm, false)
                    .await,
                Err(FirmError::NotAuthorized)
            ));
            firm_secrets::put(
                &db,
                SecretPutRequest {
                    actor_role: Role::Admin,
                    actor_person_id: Some(admin),
                    firm_id: firm,
                    provider: IntegrationProvider::Slack,
                    kind: IntegrationSecretKind::SlackBotToken,
                    value: "synthetic-test-token",
                },
                &cloud::FakeKms::new("test"),
            )
            .await
            .unwrap();
            assert!(matches!(
                ProjectUpdates
                    .set(&db, Role::Admin, Some(other_admin), firm, false)
                    .await,
                Err(FirmError::NotAuthorized)
            ));
            ProjectUpdates
                .set(&db, Role::Admin, Some(admin), firm, false)
                .await
                .unwrap();
            ProfitDigest
                .set(&db, Role::Owner, None, firm, true)
                .await
                .unwrap();
            assert!(!ProjectUpdates.enabled(&db, firm).await.unwrap());
            assert!(ProfitDigest.enabled(&db, firm).await.unwrap());
            assert!(ProjectUpdates.enabled(&db, other_firm).await.unwrap());
            assert!(!ProfitDigest.enabled(&db, other_firm).await.unwrap());
        })
        .await;
    }
}
