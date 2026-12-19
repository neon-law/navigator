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
