//! Read each Firm's people and sync its Forgejo owners and Project teams.
use anyhow::Context as _;
use cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;
use cloud::forgejo_operator::ForgejoOperator;
use cloud::forgejo_organization::{ForgejoOrganizations, FORGEJO_IDENTITY_DIR};
use store::firms::forgejo_membership::{self, FirmSync};
use uuid::Uuid;
use workflows::dbos_engine::forgejo_membership::Source;

pub(crate) struct ForgejoMembership(pub store::postgres::PostgresDb);

#[async_trait::async_trait]
impl Source for ForgejoMembership {
    async fn firms(&self) -> anyhow::Result<Vec<Uuid>> {
        Ok(forgejo_membership::firms(&self.0).await?)
    }

    async fn sync(&self, firm: Uuid) -> anyhow::Result<FirmSync> {
        let root = std::env::var(NAVIGATOR_FORGEJO_ROOT_URL_ENV)
            .context(NAVIGATOR_FORGEJO_ROOT_URL_ENV)?;
        let directory = std::env::var(FORGEJO_IDENTITY_DIR).context(FORGEJO_IDENTITY_DIR)?;
        let organizations = ForgejoOrganizations::projected(
            &root,
            std::path::Path::new(&directory).join("provisioner"),
        )?;
        let operator = ForgejoOperator::from_env()
            .await?
            .context("the Forgejo operator identity is not configured")?;
        Ok(forgejo_membership::sync(&self.0, firm, &organizations, &operator).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deployment that names no Forgejo, or gives Navigator no operator
    /// identity there, says which setting is missing instead of syncing.
    #[tokio::test]
    async fn a_sync_names_the_setting_the_deployment_lacks() {
        store::test_support::with_native_application_fixture(|_, pg| async move {
            let source = ForgejoMembership(pg.clone());
            assert_eq!(
                source.firms().await.unwrap(),
                forgejo_membership::firms(&pg).await.unwrap()
            );
            let refusal = || async { source.sync(Uuid::now_v7()).await.unwrap_err().to_string() };
            // Nextest runs each test in its own process.
            std::env::remove_var(NAVIGATOR_FORGEJO_ROOT_URL_ENV);
            assert_eq!(refusal().await, NAVIGATOR_FORGEJO_ROOT_URL_ENV);
            std::env::set_var(
                NAVIGATOR_FORGEJO_ROOT_URL_ENV,
                "https://forgejo.example.test",
            );
            std::env::remove_var(FORGEJO_IDENTITY_DIR);
            assert_eq!(refusal().await, FORGEJO_IDENTITY_DIR);
            let identities = tempfile::tempdir().unwrap();
            std::env::set_var(FORGEJO_IDENTITY_DIR, identities.path());
            assert!(!refusal().await.is_empty());
        })
        .await;
    }
}
