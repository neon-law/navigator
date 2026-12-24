//! A Firm's organization on the installation's Forgejo, reconciled by
//! Navigator's provisioning identity.
//!
//! The installation sets `DISABLE_REGULAR_ORG_CREATION`, so only a site
//! administrator may create an organization. Navigator holds one dedicated
//! provisioning identity with a rotating grant under [`FORGEJO_IDENTITY_DIR`]. [`ForgejoOrganizations`] is the only client that
//! uses it, and it does two things: make sure an organization of a given name
//! exists and is private, and make sure a given account sits in that
//! organization's owners team. Both converge: a re-run against an existing
//! organization, or a member already present, writes nothing.
//!
//! Every call is bounded by a request timeout, and the token never appears in
//! a `Debug` rendering or an error.

use std::{collections::BTreeSet, time::Duration};

use serde::Deserialize;

use crate::forge::ForgeError;
use crate::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;

/// Operator-owned directory containing separate workload identities per Firm and duty.
pub const FORGEJO_IDENTITY_DIR: &str = "NAVIGATOR_FORGEJO_IDENTITY_DIR";

#[derive(Clone)]
pub(crate) enum ForgejoCredential {
    Supplied(String),
    Projected {
        directory: std::path::PathBuf,
        origin: String,
    },
}

impl ForgejoCredential {
    pub(crate) async fn read(&self) -> Result<String, ForgeError> {
        match self {
            Self::Supplied(token) => Ok(token.clone()),
            Self::Projected { directory, origin } => projected_credential(directory, origin).await,
        }
    }
}

/// Read the current identity from an operator-controlled mount. Each duty has
/// its own issuer, service-account subject, audience, and recipient origin.
pub async fn projected_credential(
    directory: &std::path::Path,
    origin: &str,
) -> Result<String, ForgeError> {
    let binding = read_projection_binding(directory).await?;
    read_projection_token(directory, origin, &binding).await
}

pub(crate) async fn read_projection_binding<T: serde::de::DeserializeOwned>(
    directory: &std::path::Path,
) -> Result<T, ForgeError> {
    let invalid = || ForgeError::InvalidConfig(FORGEJO_IDENTITY_DIR);
    if !directory.is_absolute() {
        return Err(invalid());
    }
    serde_json::from_slice(
        &tokio::fs::read(directory.join("binding.json"))
            .await
            .map_err(|_| invalid())?,
    )
    .map_err(|_| invalid())
}

pub(crate) async fn read_projection_token(
    directory: &std::path::Path,
    origin: &str,
    binding: &model::forgejo_projection::Binding,
) -> Result<String, ForgeError> {
    let invalid = || ForgeError::InvalidConfig(FORGEJO_IDENTITY_DIR);
    if binding.origin.trim_end_matches('/') != origin.trim_end_matches('/') {
        return Err(invalid());
    }
    let raw = tokio::fs::read_to_string(directory.join("token"))
        .await
        .map_err(|_| invalid())?;
    let token = raw.trim();
    model::forgejo_projection::validate(token, Some(binding)).map_err(|_| invalid())?;
    Ok(token.to_owned())
}
/// Every Firm organization's visibility.
pub const ORGANIZATION_VISIBILITY: &str = "private";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = concat!("neon-law-navigator/", env!("CARGO_PKG_VERSION"));
const PAGE_LIMIT: usize = 50;
/// A bound on every paged read, so a misbehaving forge cannot hold a run open.
const MAX_PAGES: usize = 200;

/// Why an organization could not be reconciled.
#[derive(Debug, thiserror::Error)]
pub enum OrganizationError {
    /// The forge itself failed, or a setting is missing or malformed.
    #[error(transparent)]
    Forge(#[from] ForgeError),
    /// The provisioning account may not create organizations: it is not a
    /// site administrator, or its token lacks `write:organization`.
    #[error(
        "the Forgejo provisioning account may not create organizations; it must be a site \
         administrator with a write:organization token"
    )]
    NotPermitted,
    /// Forgejo refused the name, and no organization holds it: a user
    /// account or a reserved name already claims it.
    #[error(
        "Forgejo refuses the organization name {name}; a user account or reserved name holds it"
    )]
    NameUnavailable { name: String },
    /// The organization has no team with owner permission to add to.
    #[error("team {id} is not a selected-repository read team of organization {organization}")]
    ProjectTeam { id: i64, organization: String },
    #[error("organization {name} has no owners team")]
    NoOwnersTeam { name: String },
    /// The organization has no `provisioning` team to add repositories to.
    #[error("organization {name} has no provisioning team")]
    NoProvisioningTeam { name: String },
    /// The forge answered for an organization of another name.
    #[error("Forgejo answered for organization {found}, not {expected}")]
    Mismatch { expected: String, found: String },
}

/// An organization as the forge reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Organization {
    /// Forgejo's numeric id for the organization. A deleted and recreated
    /// organization of the same name has a new one.
    pub id: i64,
    /// The organization's name.
    pub name: String,
    /// Whether this call created it.
    pub created: bool,
    /// Whether this call changed its visibility to private.
    pub made_private: bool,
}

struct OrganizationBody {
    id: i64,
    username: String,
    visibility: Option<String>,
}

impl<'de> Deserialize<'de> for OrganizationBody {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct WireOrganization {
            id: i64,
            username: Option<String>,
            name: Option<String>,
            visibility: Option<String>,
        }

        let wire = WireOrganization::deserialize(deserializer)?;
        let username = wire
            .username
            .or(wire.name)
            .ok_or_else(|| serde::de::Error::missing_field("username"))?;
        Ok(Self {
            id: wire.id,
            username,
            visibility: wire.visibility,
        })
    }
}

#[derive(Deserialize)]
struct TeamBody {
    id: i64,
    permission: Option<String>,
    /// Forgejo 9+ reports each team's repository units as a map; older
    /// installations report only the coarse `permission`.
    #[serde(default)]
    units_map: Option<std::collections::BTreeMap<String, serde_json::Value>>,
}

#[derive(Deserialize)]
struct ProjectTeam {
    id: i64,
    name: String,
    permission: String,
    includes_all_repositories: bool,
}

#[derive(Deserialize)]
struct TeamRepository {
    name: String,
    private: bool,
    archived: bool,
}

/// The repository grants that differ from the Firm's Project records.
pub struct ProjectTeamChanges {
    pub team: String,
    pub missing: BTreeSet<String>,
    pub stale: BTreeSet<String>,
}

/// Deployment map from immutable Firm ID to the dedicated Forgejo team ID.
pub const FORGEJO_PROJECT_TEAM_IDS: &str = "NAVIGATOR_FORGEJO_PROJECT_TEAM_IDS";

/// Deployment map from immutable Firm ID to the repositories in its Forgejo
/// organization that hold no Project.
pub const FORGEJO_NON_PROJECT_REPOSITORIES: &str = "NAVIGATOR_FORGEJO_NON_PROJECT_REPOSITORIES";

#[derive(Deserialize)]
struct UserBody {
    login: String,
}

/// Navigator's provisioning identity on one Forgejo installation.
#[derive(Clone)]
pub struct ForgejoOrganizations {
    api_base: String,
    credential: ForgejoCredential,
    http: reqwest::Client,
}

impl std::fmt::Debug for ForgejoOrganizations {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ForgejoOrganizations")
            .field("api_base", &self.api_base)
            .field("token", &"[redacted]")
            .finish_non_exhaustive()
    }
}

/// The API base of `root_url`, refusing anything but `https` (or `http` on a
/// loopback test host).
pub(crate) fn api_base(root_url: &str) -> Result<String, ForgeError> {
    let root = root_url.trim().trim_end_matches('/');
    let url = url::Url::parse(root)
        .map_err(|_| ForgeError::InvalidConfig(NAVIGATOR_FORGEJO_ROOT_URL_ENV))?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if !url.has_host()
        || !(url.scheme() == "https" || (url.scheme() == "http" && local))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ForgeError::InvalidConfig(NAVIGATOR_FORGEJO_ROOT_URL_ENV));
    }
    Ok(format!("{root}/api/v1"))
}

fn checked(
    response: Result<reqwest::Response, reqwest::Error>,
    action: &'static str,
) -> Result<reqwest::Response, ForgeError> {
    let response = response.map_err(|source| ForgeError::Request { action, source })?;
    match response.status().as_u16() {
        200..=299 => Ok(response),
        401 | 403 => Err(ForgeError::Authentication),
        status => Err(ForgeError::Api { action, status }),
    }
}

async fn json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
    action: &'static str,
) -> Result<T, ForgeError> {
    response
        .json::<T>()
        .await
        .map_err(|source| ForgeError::Response { action, source })
}

fn request(token: &str, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    builder
        .header(reqwest::header::AUTHORIZATION, format!("token {token}"))
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
}

/// The login of the account `token` authenticates, on the installation at
/// `root_url`. This is how a Firm's own access token names the account that
/// should own the Firm's organization.
///
/// # Errors
/// [`ForgeError`] for a malformed root URL, a blank or rejected token, or a
/// forge failure.
pub async fn token_login(root_url: &str, token: &str) -> Result<String, ForgeError> {
    let action = "reading the authenticated account";
    if token.trim().is_empty() {
        return Err(ForgeError::MissingConfig("Firm Forgejo access token"));
    }
    let url = format!("{}/user", api_base(root_url)?);
    let response = checked(
        request(token.trim(), reqwest::Client::new().get(url))
            .send()
            .await,
        action,
    )?;
    Ok(json::<UserBody>(response, action).await?.login)
}

impl ForgejoOrganizations {
    /// The provisioning client for the installation at `root_url`.
    ///
    /// # Errors
    /// [`ForgeError::InvalidConfig`] for a root URL that is not `https` (or
    /// `http` on a loopback test host); [`ForgeError::MissingConfig`] for a
    /// blank token.
    pub fn new(root_url: &str, token: &str) -> Result<Self, ForgeError> {
        let api_base = api_base(root_url)?;
        if token.trim().is_empty() {
            return Err(ForgeError::MissingConfig(FORGEJO_IDENTITY_DIR));
        }
        Ok(Self {
            api_base,
            credential: ForgejoCredential::Supplied(token.trim().to_string()),
            http: reqwest::Client::new(),
        })
    }

    /// Construct the organization provisioner using its rotating grant.
    pub fn projected(root: &str, directory: std::path::PathBuf) -> Result<Self, ForgeError> {
        Ok(Self {
            api_base: api_base(root)?,
            credential: ForgejoCredential::Projected {
                directory,
                origin: root.to_owned(),
            },
            http: reqwest::Client::new(),
        })
    }

    fn org_url(name: &str, api_base: &str) -> Result<String, ForgeError> {
        if !crate::workspace::is_valid_slug(name) {
            return Err(ForgeError::InvalidConfig("Forgejo organization name"));
        }
        Ok(format!("{api_base}/orgs/{name}"))
    }

    async fn find(&self, name: &str) -> Result<Option<OrganizationBody>, ForgeError> {
        let action = "reading the organization";
        let url = Self::org_url(name, &self.api_base)?;
        let response = request(&self.credential.read().await?, self.http.get(url))
            .send()
            .await;
        let response = match response {
            Ok(response) if response.status().as_u16() == 404 => return Ok(None),
            other => checked(other, action)?,
        };
        json(response, action).await.map(Some)
    }

    /// Make sure the private organization `name` exists, creating it when it
    /// does not and making it private when it is not.
    ///
    /// A concurrent run that creates the organization between this call's
    /// read and its create is adopted, not reported as a failure.
    ///
    /// # Errors
    /// [`OrganizationError::NotPermitted`] when the provisioning account may
    /// not create organizations; [`OrganizationError::NameUnavailable`] when a
    /// user account or reserved name holds `name`; [`OrganizationError::Forge`]
    /// for any other forge failure.
    pub async fn ensure(&self, name: &str) -> Result<Organization, OrganizationError> {
        let (body, created) = match self.find(name).await? {
            Some(existing) => (existing, false),
            None => match self.create(name).await? {
                Some(created) => (created, true),
                None => match self.find(name).await? {
                    // Another run created it first.
                    Some(raced) => (raced, false),
                    None => {
                        return Err(OrganizationError::NameUnavailable {
                            name: name.to_string(),
                        })
                    }
                },
            },
        };
        if body.username != name {
            return Err(OrganizationError::Mismatch {
                expected: name.to_string(),
                found: body.username,
            });
        }
        let made_private = if body.visibility.as_deref() == Some(ORGANIZATION_VISIBILITY) {
            false
        } else {
            self.make_private(name).await?;
            true
        };
        tracing::info!(
            created,
            made_private,
            "Forgejo organization reconciliation completed"
        );
        Ok(Organization {
            id: body.id,
            name: body.username,
            created,
            made_private,
        })
    }

    /// Create the organization. `None` when Forgejo refuses the name as
    /// already taken, which [`Self::ensure`] resolves by reading again.
    async fn create(&self, name: &str) -> Result<Option<OrganizationBody>, OrganizationError> {
        let action = "creating the organization";
        let response = request(
            &self.credential.read().await?,
            self.http.post(format!("{}/orgs", self.api_base)),
        )
        .json(&serde_json::json!({
            "username": name,
            "visibility": ORGANIZATION_VISIBILITY,
        }))
        .send()
        .await
        .map_err(|source| ForgeError::Request { action, source })?;
        match response.status().as_u16() {
            200..=299 => Ok(Some(json(response, action).await?)),
            403 => Err(OrganizationError::NotPermitted),
            401 => Err(ForgeError::Authentication.into()),
            409 | 422 => Ok(None),
            status => Err(ForgeError::Api { action, status }.into()),
        }
    }

    async fn make_private(&self, name: &str) -> Result<(), ForgeError> {
        let action = "making the organization private";
        let url = Self::org_url(name, &self.api_base)?;
        checked(
            request(&self.credential.read().await?, self.http.patch(url))
                .json(&serde_json::json!({ "visibility": ORGANIZATION_VISIBILITY }))
                .send()
                .await,
            action,
        )?;
        Ok(())
    }

    async fn project_team_rows<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
    ) -> Result<Vec<T>, ForgeError> {
        let mut rows = Vec::new();
        for page in 1..=1000 {
            let action = "reading live Forgejo team membership";
            let response = request(&self.credential.read().await?, self.http.get(url))
                .query(&[("page", page), ("limit", 50)])
                .send()
                .await;
            let chunk: Vec<T> = json(checked(response, action)?, action).await?;
            if chunk.is_empty() {
                return Ok(rows);
            }
            rows.extend(chunk);
        }
        Err(ForgeError::InvalidConfig("Forgejo team pagination"))
    }

    /// Converge a dedicated read team on the private, unarchived repositories
    /// in the owning organization that correspond to active Project records.
    pub async fn reconcile_project_team(
        &self,
        organization: &str,
        team_id: i64,
        active: &BTreeSet<String>,
        apply: bool,
    ) -> Result<ProjectTeamChanges, OrganizationError> {
        let org_url = Self::org_url(organization, &self.api_base)?;
        let team = self
            .project_team_rows::<ProjectTeam>(&format!("{org_url}/teams"))
            .await?
            .into_iter()
            .find(|team| {
                team.id == team_id && team.permission == "read" && !team.includes_all_repositories
            })
            .ok_or_else(|| OrganizationError::ProjectTeam {
                id: team_id,
                organization: organization.to_owned(),
            })?;
        let team_url = format!("{}/teams/{team_id}/repos", self.api_base);
        let repositories_url = format!("{org_url}/repos");
        let (repositories, members) = tokio::try_join!(
            self.project_team_rows::<TeamRepository>(&repositories_url),
            self.project_team_rows::<TeamRepository>(&team_url),
        )?;
        let desired: BTreeSet<_> = repositories
            .into_iter()
            .filter(|repo| repo.private && !repo.archived && active.contains(&repo.name))
            .map(|repo| repo.name)
            .collect();
        let current: BTreeSet<_> = members.into_iter().map(|repo| repo.name).collect();
        if desired.iter().chain(&current).any(|name| {
            matches!(name.as_str(), "" | "." | "..")
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        }) {
            return Err(ForgeError::InvalidConfig("Forgejo Project team repository name").into());
        }
        let changes = ProjectTeamChanges {
            team: team.name,
            missing: desired.difference(&current).cloned().collect(),
            stale: current.difference(&desired).cloned().collect(),
        };
        if apply {
            for (verb, repositories) in [
                (reqwest::Method::PUT, &changes.missing),
                (reqwest::Method::DELETE, &changes.stale),
            ] {
                for repository in repositories {
                    let url = format!("{team_url}/{organization}/{repository}");
                    let response = request(
                        &self.credential.read().await?,
                        self.http.request(verb.clone(), url),
                    )
                    .header(reqwest::header::CONTENT_LENGTH, "0")
                    .send()
                    .await;
                    checked(
                        response,
                        "reconciling the Forgejo Project team repository grant",
                    )?;
                }
            }
        }
        Ok(changes)
    }

    /// Make sure `login` belongs to the owners team of organization `name`.
    /// Returns whether this call added it.
    ///
    /// # Errors
    /// [`OrganizationError::NoOwnersTeam`] when the organization has no team
    /// with owner permission; [`OrganizationError::Forge`] for a malformed
    /// login or a forge failure.
    pub async fn ensure_owner(&self, name: &str, login: &str) -> Result<bool, OrganizationError> {
        if !is_valid_login(login) {
            return Err(ForgeError::InvalidConfig("Forgejo account login").into());
        }
        let owners = self.owners_team(name).await?;
        let added = self.ensure_team_member(owners, login).await?;
        if added {
            tracing::info!("Forgejo organization owner added");
        }
        Ok(added)
    }

    /// Make sure `login` belongs to team `team_id`. Returns whether this call
    /// added it.
    ///
    /// # Errors
    /// [`OrganizationError::Forge`] for a malformed login or a forge failure.
    pub async fn ensure_team_member(
        &self,
        team_id: i64,
        login: &str,
    ) -> Result<bool, OrganizationError> {
        if !is_valid_login(login) {
            return Err(ForgeError::InvalidConfig("Forgejo account login").into());
        }
        let member = format!("{}/teams/{team_id}/members/{login}", self.api_base);
        let action = "reading the team membership";
        let response = request(&self.credential.read().await?, self.http.get(&member))
            .send()
            .await;
        match response {
            Ok(response) if response.status().as_u16() == 404 => {}
            other => {
                checked(other, action)?;
                return Ok(false);
            }
        }
        checked(
            // Forgejo reads no body here, but a bodiless PUT goes out
            // without a `Content-Length` and is refused with 411 Length
            // Required in front of the forge (ENG-1226).
            request(&self.credential.read().await?, self.http.put(&member))
                .header(reqwest::header::CONTENT_LENGTH, "0")
                .send()
                .await,
            "adding the team member",
        )?;
        Ok(true)
    }

    /// The logins in team `team_id`.
    ///
    /// # Errors
    /// A forge failure.
    pub async fn team_member_logins(&self, team_id: i64) -> Result<Vec<String>, OrganizationError> {
        let action = "listing the team members";
        let mut logins = Vec::new();
        for page in 1..=MAX_PAGES {
            let url = format!(
                "{}/teams/{team_id}/members?page={page}&limit={PAGE_LIMIT}",
                self.api_base
            );
            let response = checked(
                request(&self.credential.read().await?, self.http.get(url))
                    .send()
                    .await,
                action,
            )?;
            let members: Vec<UserBody> = json(response, action).await?;
            let last = members.len() < PAGE_LIMIT;
            logins.extend(members.into_iter().map(|member| member.login));
            if last {
                break;
            }
        }
        // A list cut at the read bound only misses removals; every addition
        // is checked member by member.
        Ok(logins)
    }

    /// Take `login` out of team `team_id`.
    ///
    /// # Errors
    /// A malformed login or a forge failure.
    pub async fn remove_team_member(
        &self,
        team_id: i64,
        login: &str,
    ) -> Result<(), OrganizationError> {
        if !is_valid_login(login) {
            return Err(ForgeError::InvalidConfig("Forgejo account login").into());
        }
        let member = format!("{}/teams/{team_id}/members/{login}", self.api_base);
        checked(
            request(&self.credential.read().await?, self.http.delete(&member))
                .send()
                .await,
            "removing the team member",
        )?;
        Ok(())
    }

    /// The name of `organization`'s team `team_id`, when it is a
    /// selected-repository read team: the only shape a Firm's Project team
    /// may take.
    ///
    /// # Errors
    /// [`OrganizationError::ProjectTeam`] for any other team, or a forge
    /// failure.
    pub async fn project_team(
        &self,
        organization: &str,
        team_id: i64,
    ) -> Result<String, OrganizationError> {
        let org_url = Self::org_url(organization, &self.api_base)?;
        self.project_team_rows::<ProjectTeam>(&format!("{org_url}/teams"))
            .await?
            .into_iter()
            .find(|team| {
                team.id == team_id && team.permission == "read" && !team.includes_all_repositories
            })
            .map(|team| team.name)
            .ok_or_else(|| OrganizationError::ProjectTeam {
                id: team_id,
                organization: organization.to_owned(),
            })
    }

    async fn owners_team(&self, name: &str) -> Result<i64, OrganizationError> {
        let action = "listing the organization's teams";
        let url = format!("{}/teams", Self::org_url(name, &self.api_base)?);
        let response = checked(
            request(&self.credential.read().await?, self.http.get(url))
                .send()
                .await,
            action,
        )?;
        let teams: Vec<TeamBody> = json(response, action).await?;
        teams
            .into_iter()
            .find(|team| team.permission.as_deref() == Some("owner"))
            .map(|team| team.id)
            .ok_or_else(|| OrganizationError::NoOwnersTeam {
                name: name.to_string(),
            })
    }

    /// The logins in the owners team of organization `name`.
    ///
    /// # Errors
    /// [`OrganizationError::NoOwnersTeam`] or a forge failure.
    pub async fn owner_logins(&self, name: &str) -> Result<Vec<String>, OrganizationError> {
        let owners = self.owners_team(name).await?;
        self.team_member_logins(owners).await
    }

    /// Take `login` out of the owners team of organization `name`.
    ///
    /// # Errors
    /// [`OrganizationError::NoOwnersTeam`], a malformed login, or a forge
    /// failure (Forgejo refuses to remove an organization's last owner).
    pub async fn remove_owner(&self, name: &str, login: &str) -> Result<(), OrganizationError> {
        if !is_valid_login(login) {
            return Err(ForgeError::InvalidConfig("Forgejo account login").into());
        }
        let owners = self.owners_team(name).await?;
        self.remove_team_member(owners, login).await?;
        tracing::info!("Forgejo organization owner removed");
        Ok(())
    }

    /// Make sure `login` belongs to the `provisioning` team of organization
    /// `name` — the team whose repository units include `Code: Read` and
    /// `Code: Write`, the membership a repository-provisioning account uses
    /// to create and repair the Firm's Project repositories (ENG-1498).
    /// Returns whether this call added it.
    ///
    /// # Errors
    /// [`OrganizationError::NoProvisioningTeam`] when the organization has no
    /// team that can read and write repository code; [`OrganizationError::Forge`]
    /// for a malformed login or a forge failure.
    pub async fn ensure_repository_provisioner(
        &self,
        name: &str,
        login: &str,
    ) -> Result<bool, OrganizationError> {
        if !is_valid_login(login) {
            return Err(ForgeError::InvalidConfig("Forgejo account login").into());
        }
        let action = "listing the organization's teams";
        let url = format!("{}/teams", Self::org_url(name, &self.api_base)?);
        let response = checked(
            request(&self.credential.read().await?, self.http.get(url))
                .send()
                .await,
            action,
        )?;
        let teams: Vec<TeamBody> = json(response, action).await?;
        let provisions = teams.into_iter().find(|team| {
            let units = team.units_map.as_ref();
            let code_units = units.is_none_or(|map| {
                map.keys().any(|unit| {
                    // Forgejo unit keys are dotted (`repo.code`); the last
                    // segment names the unit.
                    unit.rsplit('.')
                        .next()
                        .is_some_and(|name| name.eq_ignore_ascii_case("code"))
                })
            });
            team.permission.as_deref() == Some("admin")
                || (team.permission.as_deref() == Some("write") && code_units)
        });
        let Some(team) = provisions else {
            return Err(OrganizationError::NoProvisioningTeam {
                name: name.to_string(),
            });
        };
        let member = format!("{}/teams/{}/members/{login}", self.api_base, team.id);
        let action = "reading the provisioning team membership";
        let response = request(&self.credential.read().await?, self.http.get(&member))
            .send()
            .await;
        match response {
            Ok(response) if response.status().as_u16() == 404 => {}
            other => {
                checked(other, action)?;
                return Ok(false);
            }
        }
        checked(
            // ENG-1226, as `ensure_owner`: a bodiless PUT without an explicit
            // `Content-Length` is refused 411 in front of the forge.
            request(&self.credential.read().await?, self.http.put(&member))
                .header(reqwest::header::CONTENT_LENGTH, "0")
                .send()
                .await,
            "adding the provisioning team member",
        )?;
        tracing::info!("Forgejo organization provisioning member added");
        Ok(true)
    }
}

/// Whether `login` has the shape of a Forgejo account name, so it can be
/// placed in a URL path: ASCII letters, digits, `-`, `_`, and `.`, starting
/// with a letter or digit, at most 40 characters.
fn is_valid_login(login: &str) -> bool {
    !login.is_empty()
        && login.len() <= 40
        && login
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && login
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[cfg(test)]
mod tests {
    use super::{
        projected_credential, token_login, ForgejoOrganizations, OrganizationError,
        FORGEJO_IDENTITY_DIR, MAX_PAGES, PAGE_LIMIT,
    };
    use crate::forge::ForgeError;
    use serde_json::json;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const ORG: &str = "example-law-pc";

    #[tokio::test]
    async fn the_project_team_is_a_read_team_scoped_to_chosen_repositories() {
        use wiremock::matchers::query_param;
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}/teams")))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 7, "name": "Owners", "permission": "owner", "includes_all_repositories": true},
                {"id": 8, "name": "everything", "permission": "read", "includes_all_repositories": true},
                {"id": 9, "name": "projects", "permission": "read", "includes_all_repositories": false}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}/teams")))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/locked-org/teams"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/broken-org/teams"))
            .respond_with(ResponseTemplate::new(502))
            .mount(&server)
            .await;
        let client = ForgejoOrganizations::new(&server.uri(), "synthetic-token").unwrap();
        assert_eq!(client.project_team(ORG, 9).await.unwrap(), "projects");
        for team in [7, 8, 10] {
            assert!(matches!(
                client.project_team(ORG, team).await,
                Err(OrganizationError::ProjectTeam { id, .. }) if id == team
            ));
        }
        assert!(matches!(
            client.project_team("locked-org", 9).await,
            Err(OrganizationError::Forge(ForgeError::Authentication))
        ));
        assert!(matches!(
            client.project_team("broken-org", 9).await,
            Err(OrganizationError::Forge(ForgeError::Api {
                status: 502,
                ..
            }))
        ));
        assert!(matches!(
            client.project_team("Not A Slug", 9).await,
            Err(OrganizationError::Forge(ForgeError::InvalidConfig(_)))
        ));
    }

    /// A malformed account login is refused before any team request.
    #[tokio::test]
    async fn team_membership_changes_refuse_a_malformed_login() {
        let server = MockServer::start().await;
        let client = ForgejoOrganizations::new(&server.uri(), "synthetic-token").unwrap();
        let refused = |result: Result<(), OrganizationError>| {
            matches!(
                result,
                Err(OrganizationError::Forge(ForgeError::InvalidConfig(
                    "Forgejo account login"
                )))
            )
        };
        assert!(refused(
            client.ensure_team_member(9, "../owners").await.map(drop)
        ));
        assert!(refused(client.remove_team_member(9, "-leading").await));
        assert!(refused(
            client
                .ensure_repository_provisioner("sample-matter", "")
                .await
                .map(drop)
        ));
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn provisioner_reads_renewed_grant_and_refuses_lost_or_foreign_binding() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let server = MockServer::start().await;
        let mount = tempfile::tempdir().unwrap();
        let binding = json!({"origin":server.uri(),"issuer":"test-issuer","subject":"provisioner","audience":"org"});
        let binding_path = mount.path().join("binding.json");
        std::fs::write(&binding_path, binding.to_string()).unwrap();
        let client =
            ForgejoOrganizations::projected(&server.uri(), mount.path().to_owned()).unwrap();
        let now = chrono::Utc::now().timestamp();
        for issued in [now - 10, now] {
            let claims = json!({"iss":"test-issuer","sub":"provisioner","aud":"org","iat":issued,"exp":issued+600});
            let token = format!(
                "fixture.{}.fixture",
                URL_SAFE_NO_PAD.encode(claims.to_string())
            );
            std::fs::write(mount.path().join("token"), &token).unwrap();
            Mock::given(method("GET"))
                .and(path(format!("/api/v1/orgs/{ORG}")))
                .and(header("authorization", format!("token {token}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(org(1, "private")))
                .expect(1)
                .mount(&server)
                .await;
            assert!(client.find(ORG).await.unwrap().is_some());
        }
        let mut foreign = binding.clone();
        foreign["origin"] = json!("https://another.example.test");
        std::fs::write(&binding_path, foreign.to_string()).unwrap();
        assert!(client.find(ORG).await.is_err());
        std::fs::write(binding_path, binding.to_string()).unwrap();
        std::fs::remove_file(mount.path().join("token")).unwrap();
        assert!(client.find(ORG).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    fn org(id: i64, visibility: &str) -> serde_json::Value {
        json!({ "id": id, "name": "Example Law PC", "username": ORG, "visibility": visibility })
    }

    fn client(server: &MockServer) -> ForgejoOrganizations {
        ForgejoOrganizations::new(&server.uri(), "provisioner-token").unwrap()
    }

    #[tokio::test]
    async fn a_foreign_answer_or_a_refused_create_is_not_adopted() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "id": 3, "username": "another-org", "visibility": "private" }),
            ))
            .mount(&server)
            .await;
        assert!(matches!(
            client(&server).ensure(ORG).await,
            Err(OrganizationError::Mismatch { expected, found })
                if expected == ORG && found == "another-org"
        ));

        for (status, expected) in [(401_u16, "authentication"), (500, "500")] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(404))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status))
                .mount(&server)
                .await;
            let error = client(&server).ensure(ORG).await.unwrap_err();
            assert!(
                matches!(error, OrganizationError::Forge(_)),
                "{status}: {error}"
            );
            assert!(
                error.to_string().to_lowercase().contains(expected),
                "{status}: {error}"
            );
        }
    }

    #[tokio::test]
    async fn a_relative_identity_directory_is_refused_before_it_is_read() {
        let error = super::projected_credential(
            std::path::Path::new("relative/identity"),
            "https://forge.example.test",
        )
        .await
        .unwrap_err();
        assert!(matches!(error, ForgeError::InvalidConfig(_)), "{error}");
    }

    #[test]
    fn configuration_is_refused_before_any_request() {
        assert!(ForgejoOrganizations::new("http://forge.example.test", "t").is_err());
        assert!(ForgejoOrganizations::new("https://forge.example.test", " ").is_err());
        let client = ForgejoOrganizations::new("https://forge.example.test/", "secret").unwrap();
        let rendered = format!("{client:?}");
        assert!(!rendered.contains("secret"), "{rendered}");
        assert!(rendered.contains("https://forge.example.test/api/v1"));
    }

    #[tokio::test]
    async fn a_missing_organization_is_created_private_by_the_provisioning_account() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/orgs"))
            .and(header("authorization", "token provisioner-token"))
            .and(body_json(
                json!({ "username": ORG, "visibility": "private" }),
            ))
            .respond_with(ResponseTemplate::new(201).set_body_json(org(7, "private")))
            .expect(1)
            .mount(&server)
            .await;

        let organization = client(&server).ensure(ORG).await.unwrap();
        assert_eq!(organization.id, 7);
        assert_eq!(organization.name, ORG);
        assert!(organization.created);
        assert!(!organization.made_private);
    }

    #[tokio::test]
    async fn an_existing_private_organization_converges_without_a_write() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(org(7, "private")))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let client = client(&server);
        for _ in 0..2 {
            let organization = client.ensure(ORG).await.unwrap();
            assert_eq!(organization.id, 7);
            assert!(!organization.created && !organization.made_private);
        }
    }

    #[tokio::test]
    async fn a_public_organization_is_made_private() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(org(7, "public")))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .and(body_json(json!({ "visibility": "private" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(org(7, "private")))
            .expect(1)
            .mount(&server)
            .await;

        let organization = client(&server).ensure(ORG).await.unwrap();
        assert!(organization.made_private);
        assert!(!organization.created);
    }

    #[tokio::test]
    async fn a_concurrent_create_is_adopted() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(org(9, "private")))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/orgs"))
            .respond_with(ResponseTemplate::new(422))
            .expect(1)
            .mount(&server)
            .await;

        let organization = client(&server).ensure(ORG).await.unwrap();
        assert_eq!(organization.id, 9);
        assert!(!organization.created);
    }

    #[tokio::test]
    async fn a_name_held_by_a_user_account_is_refused() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/orgs"))
            .respond_with(ResponseTemplate::new(422))
            .mount(&server)
            .await;

        let error = client(&server).ensure(ORG).await.unwrap_err();
        assert!(
            matches!(&error, OrganizationError::NameUnavailable { name } if name == ORG),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_provisioning_account_without_site_administration_is_named() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/orgs"))
            .respond_with(
                ResponseTemplate::new(403).set_body_json(json!({ "message": "%!s(<nil>)" })),
            )
            .mount(&server)
            .await;

        let error = client(&server).ensure(ORG).await.unwrap_err();
        assert!(matches!(error, OrganizationError::NotPermitted), "{error}");
        assert!(error.to_string().contains("site administrator"));
    }

    #[tokio::test]
    async fn an_invalid_organization_name_never_reaches_the_forge() {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let client = client(&server);
        for name in ["Example Law", "../admin", "", "a/b"] {
            assert!(matches!(
                client.ensure(name).await,
                Err(OrganizationError::Forge(ForgeError::InvalidConfig(_)))
            ));
        }
        assert!(matches!(
            client.ensure_owner(ORG, "../x").await,
            Err(OrganizationError::Forge(ForgeError::InvalidConfig(_)))
        ));
    }

    #[tokio::test]
    async fn project_team_preview_and_apply_keep_only_active_project_repositories() {
        let server = MockServer::start().await;
        for (endpoint, body) in [
            (
                "/api/v1/orgs/synthetic-firm/teams",
                serde_json::json!([
                    {"id": 3, "name": "Project readers", "permission": "read", "includes_all_repositories": false}
                ]),
            ),
            (
                "/api/v1/orgs/synthetic-firm/repos",
                serde_json::json!([
                    {"name": "example-current", "private": true, "archived": false},
                    {"name": "example-reopened", "private": true, "archived": false},
                    {"name": "example-closed", "private": true, "archived": true},
                    {"name": "example-other", "private": true, "archived": false}
                ]),
            ),
            (
                "/api/v1/teams/3/repos",
                serde_json::json!([
                    {"name": "example-current", "private": true, "archived": false},
                    {"name": "example-closed", "private": true, "archived": true},
                    {"name": "example-other", "private": true, "archived": false}
                ]),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(endpoint))
                .and(wiremock::matchers::query_param("page", "1"))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(2)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(endpoint))
                .and(wiremock::matchers::query_param("page", "2"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
                .expect(2)
                .mount(&server)
                .await;
        }
        for (verb, repo) in [
            ("PUT", "example-reopened"),
            ("DELETE", "example-closed"),
            ("DELETE", "example-other"),
        ] {
            Mock::given(method(verb))
                .and(path(format!("/api/v1/teams/3/repos/synthetic-firm/{repo}")))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
        }
        let client = ForgejoOrganizations::new(&server.uri(), "fixture").unwrap();
        let active = ["example-current".into(), "example-reopened".into()]
            .into_iter()
            .collect();
        let preview = client
            .reconcile_project_team("synthetic-firm", 3, &active, false)
            .await
            .unwrap();
        assert_eq!(
            preview.missing.into_iter().collect::<Vec<_>>(),
            ["example-reopened"]
        );
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method == "GET"));
        client
            .reconcile_project_team("synthetic-firm", 3, &active, true)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_failing_forge_names_each_organization_and_team_read() {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        assert!(matches!(
            token_login(&server.uri(), "firm-token").await,
            Err(ForgeError::Api { action, status: 500 })
                if action == "reading the authenticated account"
        ));
        let client = client(&server);
        assert!(matches!(
        client.owner_logins(ORG).await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 500 })) if action == "listing the organization's teams"
        ));
        assert!(matches!(
        client
                            .ensure_repository_provisioner(ORG, "alice")
                            .await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 500 })) if action == "listing the organization's teams"
        ));
        assert!(matches!(
        client.team_member_logins(7).await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 500 })) if action == "listing the team members"
        ));
        assert!(matches!(
        client.remove_team_member(7, "alice").await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 500 })) if action == "removing the team member"
        ));
        assert!(matches!(
        client.ensure_team_member(7, "alice").await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 500 })) if action == "reading the team membership"
        ));
        assert!(matches!(
        client.project_team(ORG, 7).await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 500 })) if action == "reading live Forgejo team membership"
        ));
    }

    #[tokio::test]
    async fn a_refused_write_after_a_successful_read_names_the_write() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/teams/7/members/alice"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}/teams")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 7, "name": "provisioning", "permission": "admin"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(org(7, "public")))
            .mount(&server)
            .await;
        for verb in ["PUT", "PATCH"] {
            Mock::given(method(verb))
                .respond_with(ResponseTemplate::new(500))
                .mount(&server)
                .await;
        }
        let client = client(&server);
        assert!(matches!(
        client.ensure_team_member(7, "alice").await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 500 })) if action == "adding the team member"
        ));
        assert!(matches!(
        client
                            .ensure_repository_provisioner(ORG, "alice")
                            .await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 500 })) if action == "adding the provisioning team member"
        ));
        assert!(matches!(
        client.ensure(ORG).await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 500 })) if action == "making the organization private"
        ));
    }

    async fn mount_rows(server: &MockServer, endpoint: &str, rows: serde_json::Value) {
        for (page, body) in [("1", rows), ("2", json!([]))] {
            Mock::given(method("GET"))
                .and(path(endpoint))
                .and(wiremock::matchers::query_param("page", page))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(server)
                .await;
        }
    }

    #[tokio::test]
    async fn a_project_team_reconcile_stops_at_a_missing_team_a_bad_name_or_a_refused_grant() {
        let server = MockServer::start().await;
        let team = |id: i64| json!([{"id": id, "name": "Project readers", "permission": "read", "includes_all_repositories": false}]);
        let repository = |name: &str| json!([{"name": name, "private": true, "archived": false}]);
        mount_rows(&server, "/api/v1/orgs/firm-a/teams", json!([])).await;
        mount_rows(&server, "/api/v1/orgs/firm-b/teams", team(3)).await;
        mount_rows(&server, "/api/v1/orgs/firm-c/teams", team(4)).await;
        mount_rows(&server, "/api/v1/orgs/firm-c/repos", json!([])).await;
        mount_rows(&server, "/api/v1/teams/4/repos", repository("bad name")).await;
        mount_rows(&server, "/api/v1/orgs/firm-d/teams", team(5)).await;
        mount_rows(
            &server,
            "/api/v1/orgs/firm-d/repos",
            repository("example-current"),
        )
        .await;
        mount_rows(&server, "/api/v1/teams/5/repos", json!([])).await;
        let client = client(&server);
        let active = std::iter::once("example-current".to_owned()).collect();

        assert!(matches!(
            client.reconcile_project_team("firm-a", 3, &active, true).await,
            Err(OrganizationError::ProjectTeam { id: 3, organization }) if organization == "firm-a"
        ));
        assert!(matches!(
        client
                            .reconcile_project_team("firm-b", 3, &active, true)
                            .await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 404 })) if action == "reading live Forgejo team membership"
        ));
        assert!(matches!(
            client
                .reconcile_project_team("firm-c", 4, &active, true)
                .await,
            Err(OrganizationError::Forge(ForgeError::InvalidConfig(
                "Forgejo Project team repository name"
            )))
        ));
        assert!(matches!(
        client
                            .reconcile_project_team("firm-d", 5, &active, true)
                            .await,
        Err(OrganizationError::Forge(ForgeError::Api { action, status: 404 })) if action == "reconciling the Forgejo Project team repository grant"
        ));
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method != "DELETE"));
    }

    #[tokio::test]
    async fn the_owner_is_added_once_to_the_owners_team() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}/teams")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 3, "name": "Readers", "permission": "read" },
                { "id": 4, "name": "Owners", "permission": "owner" },
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/teams/4/members/firm-account"))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/teams/4/members/firm-account"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "login": "firm-account" })),
            )
            .mount(&server)
            .await;
        // ENG-1226: a bodiless PUT with no `Content-Length` is answered 411
        // Length Required in front of Forgejo, so the length must be stated.
        Mock::given(method("PUT"))
            .and(path("/api/v1/teams/4/members/firm-account"))
            .and(header("content-length", "0"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        let client = client(&server);
        assert!(client.ensure_owner(ORG, "firm-account").await.unwrap());
        assert!(!client.ensure_owner(ORG, "firm-account").await.unwrap());
    }

    #[tokio::test]
    async fn owners_are_listed_and_one_is_removed() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}/teams")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 4, "name": "Owners", "permission": "owner" },
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/teams/4/members"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "login": "firm-account" }, { "login": "former-admin" },
            ])))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v1/teams/4/members/former-admin"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        let client = client(&server);
        assert_eq!(
            client.owner_logins(ORG).await.unwrap(),
            ["firm-account", "former-admin"]
        );
        client.remove_owner(ORG, "former-admin").await.unwrap();
        assert!(client.remove_owner(ORG, "../admin").await.is_err());
    }

    #[tokio::test]
    async fn an_organization_without_an_owners_team_is_reported() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}/teams")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        assert!(matches!(
            client(&server).ensure_owner(ORG, "firm-account").await,
            Err(OrganizationError::NoOwnersTeam { .. })
        ));
    }

    #[tokio::test]
    async fn a_firm_token_names_its_account() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .and(header("authorization", "token firm-token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "login": "firm-account" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            token_login(&server.uri(), "firm-token").await.unwrap(),
            "firm-account"
        );
        assert!(matches!(
            token_login(&server.uri(), " ").await,
            Err(ForgeError::MissingConfig(_))
        ));
    }

    /// ENG-1498: the Firm account joins a team that can read and write
    /// repository code — added once through a bodiless PUT (ENG-1226), then
    /// already a member; an organization with no such team is refused
    /// before any membership write.
    #[tokio::test]
    async fn a_provisioning_team_receives_the_firm_account_once() {
        let server = MockServer::start().await;
        let api = "/api/v1/orgs/example-law-pc";
        // Forgejo serves team membership under /teams/{id}, outside the org.
        let member = "/api/v1/teams/7/members/firm-account";
        Mock::given(method("GET"))
            .and(path(format!("{api}/teams")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 7, "name": "provisioning", "permission": "write",
                 "units_map": {"repo.code": "read/write"}}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(member))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(member))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(member))
            .and(header("content-length", "0"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let organizations = client(&server);
        assert!(organizations
            .ensure_repository_provisioner(ORG, "firm-account")
            .await
            .unwrap());
        assert!(!organizations
            .ensure_repository_provisioner(ORG, "firm-account")
            .await
            .unwrap());
        server.verify().await;

        // A team without write access to repository code does not qualify,
        // and the refusal happens before any membership write.
        let refusing = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("{api}/teams")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 3, "name": "readers", "permission": "read"}
            ])))
            .mount(&refusing)
            .await;
        assert!(matches!(
            client(&refusing)
                .ensure_repository_provisioner(ORG, "firm-account")
                .await,
            Err(OrganizationError::NoProvisioningTeam { .. })
        ));
        assert_eq!(refusing.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn unreadable_and_unreachable_organization_reads_create_nothing() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 4})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let unnamed = ForgejoOrganizations::new(&server.uri(), "synthetic-token").unwrap();
        assert!(matches!(
            unnamed.ensure("sample-firm").await,
            Err(OrganizationError::Forge(ForgeError::Response { .. }))
        ));
        let absent =
            ForgejoOrganizations::new(crate::test_http::DEAD_ORIGIN, "synthetic-token").unwrap();
        assert!(matches!(
            absent.ensure("sample-firm").await,
            Err(OrganizationError::Forge(ForgeError::Request { .. }))
        ));
        assert!(matches!(
            absent.create("sample-firm").await,
            Err(OrganizationError::Forge(ForgeError::Request {
                action: "creating the organization",
                ..
            }))
        ));
    }

    #[tokio::test]
    async fn team_members_are_read_across_full_pages_up_to_the_bound() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/teams/7/members"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(vec![json!({"login": "sample-member"}); PAGE_LIMIT]),
            )
            .expect(MAX_PAGES as u64)
            .mount(&server)
            .await;
        let organizations = ForgejoOrganizations::new(&server.uri(), "synthetic-token").unwrap();
        let logins = organizations.team_member_logins(7).await.unwrap();
        assert_eq!(logins.len(), MAX_PAGES * PAGE_LIMIT);
    }

    #[tokio::test]
    async fn an_unparseable_binding_is_an_invalid_identity_directory() {
        let mount = tempfile::tempdir().unwrap();
        std::fs::write(mount.path().join("binding.json"), "{").unwrap();
        assert!(matches!(
            projected_credential(mount.path(), "https://forge.example.test").await,
            Err(ForgeError::InvalidConfig(FORGEJO_IDENTITY_DIR))
        ));
    }

    #[tokio::test]
    async fn a_team_listing_that_never_ends_is_refused() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/orgs/{ORG}/teams")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 7, "name": "Owners", "permission": "owner", "includes_all_repositories": true}
            ])))
            .mount(&server)
            .await;
        let forge = ForgejoOrganizations::new(&server.uri(), "op-token").unwrap();
        assert!(matches!(
            forge.project_team(ORG, 9).await,
            Err(OrganizationError::Forge(ForgeError::InvalidConfig(
                "Forgejo team pagination"
            )))
        ));
    }
}
