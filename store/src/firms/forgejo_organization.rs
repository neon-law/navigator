//! Provision an existing Firm's Forgejo organization.
//!
//! A Firm's organization is named by its immutable [`Firm::slug`]
//! ([`super::forgejo`]). The installation lets only a site administrator
//! create organizations, so Navigator's provisioning identity
//! ([`cloud::forgejo_organization::ForgejoOrganizations`]) creates or
//! reconciles it, and places the account the Firm's own Forgejo access token
//! authenticates in its owners team. That account can then create and copy
//! the Firm's Project repositories there with the Firm's own token; nobody
//! holds site administration to do it.
//!
//! [`reconcile`] does the forge work; [`record`] writes the result to the
//! PostgreSQL `firm_forgejo_organization` row. Both converge: a re-run against
//! a Firm whose organization already exists creates nothing, adds nobody
//! twice, and updates the one row's `reconciled_at`.

use chrono::{DateTime, Utc};
use cloud::forge::ForgeError;
use cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;
use cloud::forgejo_organization::{
    token_login, ForgejoOrganizations, OrganizationError, FORGEJO_IDENTITY_DIR,
};
use serde::Serialize;
use sqlx::Row;
use uuid::Uuid;

use super::Firm;
use crate::application_store::ApplicationStore;
use crate::postgres::PostgresDb;

/// A Firm's organization as Navigator last reconciled it: one
/// `firm_forgejo_organization` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForgejoOrganization {
    pub firm_id: Uuid,
    /// The organization's name: the Firm's slug.
    pub organization: String,
    /// Forgejo's numeric id for the organization.
    pub forgejo_id: i64,
    /// The account the Firm's own access token authenticates, kept in the
    /// organization's owners team.
    pub owner_login: String,
    /// The organization's selected-repository read team that holds the
    /// Firm's active Project repositories. Members on the Firm's approved
    /// email domain are kept in it ([`super::forgejo_membership`]).
    pub project_team_id: Option<i64>,
    pub provisioned_at: DateTime<Utc>,
    pub reconciled_at: DateTime<Utc>,
}

/// What one [`reconcile`] did on the forge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
// Each bool is one reconciliation side effect, mirroring the cloud
// organizations API's own create/adopt results; a state machine would
// obscure that the effects are independent.
#[allow(clippy::struct_excessive_bools)]
pub struct Reconciled {
    pub firm_id: Uuid,
    pub organization: String,
    pub forgejo_id: i64,
    /// Whether this run created the organization.
    pub created: bool,
    /// Whether this run changed the organization's visibility to private.
    pub made_private: bool,
    pub owner_login: String,
    /// Whether this run added [`Self::owner_login`] to the owners team.
    pub owner_added: bool,
    /// Whether this run added [`Self::owner_login`] to the provisioning team.
    pub provisioner_added: bool,
}

/// Why a Firm's organization could not be provisioned.
#[derive(Debug, thiserror::Error)]
pub enum ProvisionError {
    #[error("no such Firm")]
    NotFound,
    /// Every missing setting, named at once.
    #[error("Forgejo organization provisioning needs {0}")]
    Unavailable(String),
    #[error(transparent)]
    Organization(#[from] OrganizationError),
    #[error("database: {0}")]
    Db(String),
    #[error("PostgreSQL: {0}")]
    Postgres(#[from] sqlx::Error),
    /// The stored row names another organization; the slug is immutable, so
    /// this needs a human, not a retry.
    #[error("the Firm's recorded Forgejo organization differs from its slug")]
    RecordedElsewhere,
}

impl From<ForgeError> for ProvisionError {
    fn from(error: ForgeError) -> Self {
        Self::Organization(OrganizationError::Forge(error))
    }
}

/// [`reconcile`] the Firm's organization on the forge, then [`record`] it on
/// the Firm in PostgreSQL.
///
/// A Library request uses the Firm's projection after recording the organization.
/// A `project_team` is verified on the forge as a selected-repository read
/// team of the organization, then recorded as the Firm's Project team.
///
/// # Errors
/// Any [`ProvisionError`] from reconciliation, recording, Project team
/// verification, or Library verification.
pub async fn provision(
    application_store: &ApplicationStore,
    pg: &PostgresDb,
    firm_id: Uuid,
    with_library: bool,
    project_team: Option<i64>,
    kms: &dyn cloud::RuntimeKms,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<(Reconciled, ForgejoOrganization, Option<String>), ProvisionError> {
    let reconciled = reconcile(application_store, firm_id, kms, &lookup).await?;
    let mut recorded = record(pg, &reconciled).await?;
    if let Some(team_id) = project_team {
        let root = lookup(NAVIGATOR_FORGEJO_ROOT_URL_ENV)
            .ok_or_else(|| ProvisionError::Unavailable(NAVIGATOR_FORGEJO_ROOT_URL_ENV.into()))?;
        let directory = lookup(FORGEJO_IDENTITY_DIR)
            .ok_or_else(|| ProvisionError::Unavailable(FORGEJO_IDENTITY_DIR.into()))?;
        ForgejoOrganizations::projected(
            &root,
            std::path::Path::new(&directory).join("provisioner"),
        )?
        .project_team(&recorded.organization, team_id)
        .await?;
        recorded = set_project_team(pg, firm_id, team_id)
            .await?
            .ok_or(ProvisionError::NotFound)?;
    }
    let library_main = if with_library {
        let root = lookup(NAVIGATOR_FORGEJO_ROOT_URL_ENV)
            .ok_or_else(|| ProvisionError::Unavailable(NAVIGATOR_FORGEJO_ROOT_URL_ENV.into()))?;
        let directory = lookup(FORGEJO_IDENTITY_DIR)
            .ok_or_else(|| ProvisionError::Unavailable(FORGEJO_IDENTITY_DIR.into()))?;
        let projection = std::path::Path::new(&directory).join(recorded.firm_id.to_string());
        let forge =
            cloud::ForgejoForge::projected(&root, &recorded.organization, projection).await?;
        Some(crate::firm_library::provision_on_forgejo(&forge).await?)
    } else {
        None
    };
    Ok((reconciled, recorded, library_main))
}

/// Create or reconcile `firm_id`'s Forgejo organization with the provisioning
/// identity, and keep the Firm's own Forgejo account in its owners team.
///
/// `lookup` reads [`NAVIGATOR_FORGEJO_ROOT_URL_ENV`] and
/// [`FORGEJO_IDENTITY_DIR`]. The Firm's account comes from
/// the Firm's own projected Forgejo identity; nothing falls
/// back to another Firm's token. Every missing piece is named together before
/// any request is made.
///
/// # Errors
/// [`ProvisionError::NotFound`] for an unknown Firm,
/// [`ProvisionError::Unavailable`] naming each missing setting, or the forge's
/// refusal.
pub async fn reconcile(
    application_store: &ApplicationStore,
    firm_id: Uuid,
    _kms: &dyn cloud::RuntimeKms,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Reconciled, ProvisionError> {
    let firm: Firm = super::find_by_id(application_store, firm_id)
        .await
        .map_err(|error| ProvisionError::Db(error.to_string()))?
        .ok_or(ProvisionError::NotFound)?;
    let setting = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());
    let root = setting(NAVIGATOR_FORGEJO_ROOT_URL_ENV);
    let provisioner = setting(FORGEJO_IDENTITY_DIR);
    let mut missing = Vec::new();
    if root.is_none() {
        missing.push(NAVIGATOR_FORGEJO_ROOT_URL_ENV);
    }
    if provisioner.is_none() {
        missing.push(FORGEJO_IDENTITY_DIR);
    }
    let (Some(root), Some(directory)) = (root, provisioner) else {
        return Err(ProvisionError::Unavailable(missing.join(", ")));
    };
    let directory = std::path::PathBuf::from(directory);
    let firm_token = cloud::forgejo_organization::projected_credential(
        &directory.join(firm.id.to_string()),
        &root,
    )
    .await?;
    let organizations = ForgejoOrganizations::projected(&root, directory.join("provisioner"))?;
    let owner_login = token_login(&root, &firm_token).await?;
    let organization = organizations.ensure(&firm.slug).await?;
    let owner_added = organizations
        .ensure_owner(&organization.name, &owner_login)
        .await?;
    // ENG-1498: the Firm's account also joins the provisioning team, so it
    // can create and repair the Firm's Project repositories without site
    // administration. Idempotent like the owners-team membership above.
    let provisioner_added = organizations
        .ensure_repository_provisioner(&organization.name, &owner_login)
        .await?;
    Ok(Reconciled {
        firm_id: firm.id,
        organization: organization.name,
        forgejo_id: organization.id,
        created: organization.created,
        made_private: organization.made_private,
        owner_login,
        owner_added,
        provisioner_added,
    })
}

fn from_row(row: &sqlx::postgres::PgRow) -> Result<ForgejoOrganization, sqlx::Error> {
    Ok(ForgejoOrganization {
        firm_id: row.try_get("firm_id")?,
        organization: row.try_get("organization")?,
        forgejo_id: row.try_get("forgejo_id")?,
        owner_login: row.try_get("owner_login")?,
        project_team_id: row.try_get("project_team_id")?,
        provisioned_at: row.try_get("provisioned_at")?,
        reconciled_at: row.try_get("reconciled_at")?,
    })
}

/// Record a [`reconcile`] result on the Firm: insert its one row, or update
/// the existing row's forge id, owner, and `reconciled_at`. `provisioned_at`
/// keeps the first run's time.
///
/// # Errors
/// [`ProvisionError::RecordedElsewhere`] when the Firm's row names another
/// organization; [`ProvisionError::Postgres`] for a database failure.
pub async fn record(
    pg: &PostgresDb,
    reconciled: &Reconciled,
) -> Result<ForgejoOrganization, ProvisionError> {
    let row = sqlx::query(
        "INSERT INTO firm_forgejo_organization (firm_id,organization,forgejo_id,owner_login) \
         VALUES ($1,$2,$3,$4) \
         ON CONFLICT (firm_id) DO UPDATE SET forgejo_id=EXCLUDED.forgejo_id, \
         owner_login=EXCLUDED.owner_login, reconciled_at=now() \
         WHERE firm_forgejo_organization.organization=EXCLUDED.organization \
         RETURNING firm_id,organization,forgejo_id,owner_login,project_team_id,provisioned_at,reconciled_at",
    )
    .bind(reconciled.firm_id)
    .bind(&reconciled.organization)
    .bind(reconciled.forgejo_id)
    .bind(&reconciled.owner_login)
    .fetch_optional(pg.pool())
    .await?
    .ok_or(ProvisionError::RecordedElsewhere)?;
    Ok(from_row(&row)?)
}

/// The Firm's recorded organization, if it has been provisioned.
///
/// # Errors
/// [`ProvisionError::Postgres`] for a database failure.
pub async fn find(
    pg: &PostgresDb,
    firm_id: Uuid,
) -> Result<Option<ForgejoOrganization>, ProvisionError> {
    let row = sqlx::query(
        "SELECT firm_id,organization,forgejo_id,owner_login,project_team_id,provisioned_at,reconciled_at \
         FROM firm_forgejo_organization WHERE firm_id=$1",
    )
    .bind(firm_id)
    .fetch_optional(pg.pool())
    .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// Record `team_id` as the Firm's Project team. The caller verifies the
/// team on the forge first. Returns `None` when the Firm has no recorded
/// organization.
///
/// # Errors
/// [`ProvisionError::Postgres`] for a database failure.
pub async fn set_project_team(
    pg: &PostgresDb,
    firm_id: Uuid,
    team_id: i64,
) -> Result<Option<ForgejoOrganization>, ProvisionError> {
    let row = sqlx::query(
        "UPDATE firm_forgejo_organization SET project_team_id=$2 WHERE firm_id=$1 \
         RETURNING firm_id,organization,forgejo_id,owner_login,project_team_id,provisioned_at,reconciled_at",
    )
    .bind(firm_id)
    .bind(team_id)
    .fetch_optional(pg.pool())
    .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

#[cfg(test)]
mod tests {
    use super::{find, record, set_project_team, Reconciled};
    use crate::postgres::fixtures::{connect, fresh_schema};
    use uuid::Uuid;

    fn reconciled(firm_id: Uuid, organization: &str, forgejo_id: i64) -> Reconciled {
        Reconciled {
            firm_id,
            organization: organization.into(),
            forgejo_id,
            created: true,
            made_private: false,
            owner_login: "firm-account".into(),
            owner_added: true,
            provisioner_added: false,
        }
    }

    // Needs a live PostgreSQL; self-skips without one.
    #[tokio::test]
    async fn a_rerun_updates_the_one_row_and_keeps_the_first_provisioning_time() {
        let Some((options, database)) = fresh_schema().await else {
            return;
        };
        let pg = connect(&options, &database).await;
        let firm_id = Uuid::new_v4();
        sqlx::query("INSERT INTO firm (id,name,slug,status) VALUES ($1,'Example Law PC','example-law-pc','active')")
            .bind(firm_id)
            .execute(pg.pool())
            .await
            .unwrap();
        assert!(find(&pg, firm_id).await.unwrap().is_none());

        let first = record(&pg, &reconciled(firm_id, "example-law-pc", 7))
            .await
            .unwrap();
        assert_eq!(first.organization, "example-law-pc");
        assert_eq!(first.forgejo_id, 7);
        let second = record(&pg, &reconciled(firm_id, "example-law-pc", 9))
            .await
            .unwrap();
        assert_eq!(
            second.forgejo_id, 9,
            "a recreated organization's id is kept"
        );
        assert_eq!(second.provisioned_at, first.provisioned_at);
        assert!(second.reconciled_at >= first.reconciled_at);
        assert_eq!(find(&pg, firm_id).await.unwrap(), Some(second.clone()));
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM firm_forgejo_organization WHERE firm_id=$1")
                .bind(firm_id)
                .fetch_one(pg.pool())
                .await
                .unwrap();
        assert_eq!(rows, 1);

        assert!(matches!(
            record(&pg, &reconciled(firm_id, "another-org", 9)).await,
            Err(super::ProvisionError::RecordedElsewhere)
        ));

        assert_eq!(second.project_team_id, None);
        let teamed = set_project_team(&pg, firm_id, 12).await.unwrap().unwrap();
        assert_eq!(teamed.project_team_id, Some(12));
        let rerun = record(&pg, &reconciled(firm_id, "example-law-pc", 9))
            .await
            .unwrap();
        assert_eq!(rerun.project_team_id, Some(12), "a re-run keeps the team");
        assert!(set_project_team(&pg, Uuid::new_v4(), 12)
            .await
            .unwrap()
            .is_none());
    }
}
