//! A Project's source repository on Forgejo, in the owning Firm's namespace.
//!
//! [`ForgejoForge`] implements [`ForgeService`] against the Forgejo v1 REST
//! API. One client serves one Firm: its namespace is the Firm's immutable slug,
//! so a Project's repository is `<firm-slug>/<project-code>` and a client
//! built for one Firm can never create, adopt, read, or delete a repository in
//! another's. Each authenticated request reads the Firm's rotating workload credential.
//!
//! Adoption is verified, never assumed: an existing repository is adopted only
//! when the forge reports it private, owned by the Firm's namespace, and named
//! for the Project code. Every call is bounded by a request timeout.

mod citation;
pub use citation::{CitationFile, CitationRepository};

use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use std::collections::BTreeMap;

use base64::Engine as _;

use crate::forgejo_governance::{
    FileUpdate, Forgejo, RepositoryGovernance, UpdateProposal, REQUIRED_CHECK_CONTEXT,
};
use crate::forgejo_organization::ForgejoCredential;

use crate::forge::{
    message_binds_tree, ForgeError, ForgeRepository, ForgeService, SOURCE_TREE_TRAILER,
};

/// The Forgejo instance's root URL, for example `https://forge.example.test`.
pub const NAVIGATOR_FORGEJO_ROOT_URL_ENV: &str = "NAVIGATOR_FORGEJO_ROOT_URL";
/// Every Project repository's one branch.
pub const DEFAULT_BRANCH: &str = "main";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = concat!("neon-law-navigator/", env!("CARGO_PKG_VERSION"));

/// One Firm's Forgejo namespace and credential.
#[derive(Clone)]
pub struct ForgejoForge {
    root: String,
    api_base: String,
    owner: String,
    credential: ForgejoCredential,
    http: reqwest::Client,
}

#[cfg(test)]
impl ForgejoForge {
    /// Read the API from `api` while repositories keep this client's own root.
    #[cfg(feature = "forge-sync")]
    pub(crate) fn reading_api_from(mut self, api: &str) -> Self {
        self.api_base = format!("{api}/api/v1");
        self
    }
}

impl std::fmt::Debug for ForgejoForge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ForgejoForge")
            .field("api_base", &self.api_base)
            .field("owner", &self.owner)
            .field("token", &"[redacted]")
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct CreateRepository<'a> {
    name: &'a str,
    private: bool,
    auto_init: bool,
    default_branch: &'a str,
}

#[derive(Deserialize)]
struct RepositoryBody {
    #[cfg(feature = "git-bundle")]
    id: Option<u64>,
    empty: Option<bool>,
    archived: Option<bool>,
    html_url: Option<String>,
    name: Option<String>,
    private: Option<bool>,
    owner: Option<OwnerBody>,
}

/// Forgejo identity and emptiness for one private repository in a Firm namespace.
#[cfg(feature = "git-bundle")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupRepository {
    pub id: u64,
    pub empty: bool,
}

#[derive(Deserialize)]
struct OwnerBody {
    login: Option<String>,
}

#[derive(Serialize)]
struct ChangeFiles<'a> {
    branch: &'a str,
    message: String,
    files: Vec<ChangeFile<'a>>,
}

#[derive(Serialize)]
struct ChangeFile<'a> {
    operation: &'static str,
    path: &'a str,
    content: String,
}

#[derive(Deserialize)]
struct ChangeFilesReply {
    commit: Option<CommitReply>,
}

#[derive(Deserialize)]
struct CommitReply {
    sha: Option<String>,
}

#[derive(Deserialize)]
struct GitCommitBody {
    commit: Option<GitCommitDetail>,
}

#[derive(Deserialize)]
struct GitCommitDetail {
    message: Option<String>,
}

/// The single-commit endpoint's diff statistics (`stat=true`, the
/// documented default).
#[derive(Deserialize)]
struct CommitStatsBody {
    additions: i64,
    deletions: i64,
}

#[derive(Deserialize)]
/// A commit author as the single-commit endpoint names one.
struct CommitAuthorBody {
    name: Option<String>,
    email: Option<String>,
}

#[derive(Deserialize)]
/// The commit core the endpoint nests under `commit`.
struct CommitCoreBody {
    author: Option<CommitAuthorBody>,
    message: Option<String>,
}

#[derive(Deserialize)]
/// The single-commit endpoint's JSON envelope.
struct CommitDetailBody {
    commit: Option<CommitCoreBody>,
    stats: Option<CommitStatsBody>,
}

/// A Forgejo contents entry and its Git object ID.
#[derive(Debug, Deserialize)]
pub struct PointerDirectoryEntry {
    pub name: String,
    pub sha: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// One pushed commit's analysis-relevant facts, as the forge's
/// single-commit endpoint reports them.
#[derive(Debug, Clone, PartialEq)]
pub struct PushCommit {
    pub author_name: Option<String>,
    pub author_email: Option<String>,
    pub message: Option<String>,
    pub stats: Option<CommitStats>,
}

/// The forge's own count of a commit's insertions and deletions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitStats {
    pub insertions: i64,
    pub deletions: i64,
}

/// A commit from the Project's Git history.
#[derive(Debug, Clone, Deserialize)]
pub struct HistoryCommit {
    pub sha: String,
    commit: HistoryCommitBody,
}

#[derive(Debug, Clone, Deserialize)]
struct HistoryCommitBody {
    message: String,
    author: HistoryAuthor,
}

#[derive(Debug, Clone, Deserialize)]
struct HistoryAuthor {
    date: chrono::DateTime<chrono::Utc>,
    name: String,
}

impl HistoryCommit {
    #[must_use]
    pub fn date(&self) -> chrono::DateTime<chrono::Utc> {
        self.commit.author.date
    }

    #[must_use]
    pub fn author(&self) -> &str {
        &self.commit.author.name
    }

    #[must_use]
    pub fn subject(&self) -> &str {
        self.commit.message.lines().next().unwrap_or("").trim()
    }
}

#[derive(Deserialize)]
struct BranchBody {
    commit: BranchCommit,
}

#[derive(Deserialize)]
struct BranchCommit {
    id: String,
    timestamp: Option<String>,
}

impl ForgejoForge {
    /// A client for one Firm's namespace.
    ///
    /// # Errors
    /// [`ForgeError::InvalidConfig`] when the root URL is not `https` (or
    /// `http` on a loopback or cluster-internal test host), the namespace
    /// is not a valid slug, or the token is blank.
    pub fn new(root_url: &str, firm_slug: &str, token: &str) -> Result<Self, ForgeError> {
        if token.trim().is_empty() {
            return Err(ForgeError::MissingConfig("Firm Forgejo access token"));
        }
        Self::with_credential(
            root_url,
            firm_slug,
            ForgejoCredential::Supplied(token.trim().into()),
        )
    }

    /// Read the Firm's rotating identity from its operator-controlled directory.
    pub async fn projected(
        root: &str,
        firm: &str,
        directory: std::path::PathBuf,
    ) -> Result<Self, ForgeError> {
        let client = Self::with_credential(
            root,
            firm,
            ForgejoCredential::Projected {
                directory,
                origin: root.to_owned(),
            },
        )?;
        client.credential.read().await?;
        Ok(client)
    }

    /// Verify one private Firm rules repository through its dedicated projection.
    /// The binding is checked before any request can carry the token.
    pub async fn verify_rules_repository(
        root: &str,
        owner: &str,
        repository: &str,
        directory: &std::path::Path,
    ) -> Result<bool, ForgeError> {
        use crate::forgejo_organization::{read_projection_binding, read_projection_token};

        let binding: model::forgejo_projection::RulesBinding =
            read_projection_binding(directory).await?;
        if binding.identity.service_account_uid.is_none() {
            return Err(ForgeError::InvalidConfig("Firm rules Forgejo identity"));
        }
        if binding.repository != format!("{owner}/{repository}") {
            return Ok(false);
        }
        let token = read_projection_token(directory, root, &binding.identity).await?;
        let client = Self::new(root, owner, &token)?;
        Ok(client
            .lookup(repository, false)
            .await?
            .is_some_and(|found| client.verify_repository_url(repository, &found.url)))
    }

    fn with_credential(
        root_url: &str,
        firm_slug: &str,
        credential: ForgejoCredential,
    ) -> Result<Self, ForgeError> {
        let root = root_url.trim().trim_end_matches('/');
        let parsed = url::Url::parse(root)
            .map_err(|_| ForgeError::InvalidConfig(NAVIGATOR_FORGEJO_ROOT_URL_ENV))?;
        let internal_http = parsed.host_str().is_some_and(|host| {
            matches!(host, "localhost" | "127.0.0.1") || host.ends_with(".svc.cluster.local")
        });
        if !(parsed.scheme() == "https" || (parsed.scheme() == "http" && internal_http))
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(ForgeError::InvalidConfig(NAVIGATOR_FORGEJO_ROOT_URL_ENV));
        }
        if !crate::workspace::is_valid_slug(firm_slug) {
            return Err(ForgeError::InvalidConfig("Firm slug"));
        }
        Ok(Self {
            root: format!("{root}/"),
            api_base: format!("{root}/api/v1"),
            owner: firm_slug.to_string(),
            credential,
            http: reqwest::Client::new(),
        })
    }

    /// The Firm namespace this client is confined to.
    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    #[cfg(feature = "forge-sync")]
    pub(crate) async fn git_access(&self, code: &str) -> Result<(String, String), ForgeError> {
        self.repo_url(code)?;
        let url = format!("{}{}/{code}.git", self.root, self.owner);
        Ok((url, self.credential.read().await?))
    }

    /// Read a file at a specific revision, or use the existing default when omitted.
    pub async fn read_file_at(
        &self,
        project_code: &str,
        path: &str,
        revision: Option<&str>,
    ) -> Result<Option<String>, ForgeError> {
        let action = "reading repository file";
        let url = Self::file_endpoint(&self.repo_url(project_code)?, "raw", path)?;
        let response = self
            .request(
                self.http
                    .get(url)
                    .query(&[("ref", revision.unwrap_or(DEFAULT_BRANCH))]),
            )
            .await?
            .send()
            .await;
        let response = match response {
            Ok(response) if response.status().as_u16() == 404 => return Ok(None),
            other => Self::checked(other, action)?,
        };
        response
            .text()
            .await
            .map(Some)
            .map_err(|source| ForgeError::Response { action, source })
    }

    /// List the immediate entries in a repository directory at a pinned revision.
    #[allow(clippy::missing_errors_doc)]
    pub async fn directory_entries_at(
        &self,
        project_code: &str,
        directory: &str,
        revision: &str,
    ) -> Result<Vec<(String, bool)>, ForgeError> {
        #[derive(Deserialize)]
        struct Entry {
            name: String,
            #[serde(rename = "type")]
            kind: String,
        }
        if directory.is_empty()
            || !directory
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
            || revision.len() != 40
            || !revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(ForgeError::InvalidConfig("Project directory or commit SHA"));
        }
        let action = "listing a repository directory";
        let url = format!("{}/contents/{directory}", self.repo_url(project_code)?);
        let response = self
            .request(self.http.get(url).query(&[("ref", revision)]))
            .await?
            .send()
            .await;
        let response = match response {
            Ok(response) if response.status().as_u16() == 404 => return Ok(Vec::new()),
            other => Self::checked(other, action)?,
        };
        let entries = response
            .json::<Vec<Entry>>()
            .await
            .map_err(|source| ForgeError::Response { action, source })?;
        Ok(entries
            .into_iter()
            .map(|entry| (entry.name, entry.kind == "file"))
            .collect())
    }

    /// List the Pointer entries below one directory at an immutable commit.
    ///
    /// # Errors
    /// The Forgejo contents read fails.
    pub async fn pointer_directory_at(
        &self,
        project_code: &str,
        directory: &str,
        revision: &str,
    ) -> Result<Vec<PointerDirectoryEntry>, ForgeError> {
        let action = "listing a Pointer directory";
        let url = Self::file_endpoint(&self.repo_url(project_code)?, "contents", directory)?;
        let response = self
            .request(self.http.get(url).query(&[("ref", revision)]))
            .await?
            .send()
            .await;
        let response = match response {
            Ok(response) if response.status().as_u16() == 404 => return Ok(Vec::new()),
            other => Self::checked(other, action)?,
        };
        response
            .json()
            .await
            .map_err(|source| ForgeError::Response { action, source })
    }

    fn file_endpoint(repo_url: &str, endpoint: &str, path: &str) -> Result<url::Url, ForgeError> {
        let mut url = url::Url::parse(repo_url)
            .map_err(|_| ForgeError::InvalidConfig("Forgejo repository URL"))?;
        url.path_segments_mut()
            .map_err(|()| ForgeError::InvalidConfig("Forgejo repository URL"))?
            .push(endpoint)
            .extend(path.trim_start_matches('/').split('/'));
        Ok(url)
    }

    /// Checks that the verified repository's public URL uses this forge's
    /// configured root, including its path prefix, and this Project's path.
    #[must_use]
    pub fn verify_repository_url(&self, project_code: &str, value: &str) -> bool {
        let expected = url::Url::parse(&format!("{}{}/{project_code}", self.root, self.owner));
        let actual = url::Url::parse(value);
        let (Ok(expected), Ok(actual)) = (expected, actual) else {
            return false;
        };
        let path = actual.path().trim_end_matches('/');
        actual.origin() == expected.origin()
            && actual.username().is_empty()
            && actual.password().is_none()
            && actual.query().is_none()
            && actual.fragment().is_none()
            && path.strip_suffix(".git").unwrap_or(path) == expected.path()
    }

    fn repo_url(&self, project_code: &str) -> Result<String, ForgeError> {
        if !crate::workspace::is_valid_slug(project_code) {
            return Err(ForgeError::InvalidConfig("Project code"));
        }
        Ok(format!(
            "{}/repos/{}/{project_code}",
            self.api_base, self.owner
        ))
    }

    async fn request(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, ForgeError> {
        Ok(builder
            .header(
                reqwest::header::AUTHORIZATION,
                format!("token {}", self.credential.read().await?),
            )
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .timeout(REQUEST_TIMEOUT))
    }

    fn checked(
        response: Result<reqwest::Response, reqwest::Error>,
        action: &'static str,
    ) -> Result<reqwest::Response, ForgeError> {
        let response = response.map_err(|source| ForgeError::Request { action, source })?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            401 => Err(ForgeError::Authentication),
            status => Err(ForgeError::Api { action, status }),
        }
    }

    /// Read the token identity and its repository creation permission in this organization.
    ///
    /// # Errors
    /// Returns the Forgejo error when identity or permission lookup fails.
    pub async fn can_create_repository(&self) -> Result<bool, ForgeError> {
        #[derive(Deserialize)]
        struct Account {
            login: String,
        }
        #[derive(Deserialize)]
        struct Permissions {
            can_create_repository: bool,
        }

        let action = "reading the Forgejo token identity";
        let account = Self::checked(
            self.request(self.http.get(format!("{}/user", self.api_base)))
                .await?
                .send()
                .await,
            action,
        )?
        .json::<Account>()
        .await
        .map_err(|source| ForgeError::Response { action, source })?;
        let action = "reading the Firm organization permissions";
        let mut url = url::Url::parse(&self.api_base)
            .map_err(|_| ForgeError::InvalidConfig(NAVIGATOR_FORGEJO_ROOT_URL_ENV))?;
        url.path_segments_mut()
            .map_err(|()| ForgeError::InvalidConfig(NAVIGATOR_FORGEJO_ROOT_URL_ENV))?
            .extend(["users", &account.login, "orgs", &self.owner, "permissions"]);
        let response = self.request(self.http.get(url)).await?.send().await;
        if response.as_ref().is_ok_and(|r| r.status().as_u16() == 404) {
            return Ok(false);
        }
        let permissions = Self::checked(response, action)?
            .json::<Permissions>()
            .await
            .map_err(|source| ForgeError::Response { action, source })?;
        Ok(permissions.can_create_repository)
    }

    /// Verify the forge's description of a repository before adopting it,
    /// reporting its archived flag alongside it.
    async fn verified_with_archived(
        &self,
        project_code: &str,
        response: reqwest::Response,
        action: &'static str,
    ) -> Result<(ForgeRepository, bool, Option<bool>), ForgeError> {
        let body = response
            .json::<RepositoryBody>()
            .await
            .map_err(|source| ForgeError::Response { action, source })?;
        let url = body.html_url.ok_or(ForgeError::MissingUrl { action })?;
        let name = body.name.ok_or(ForgeError::MissingUrl { action })?;
        let owner = body.owner.and_then(|owner| owner.login);
        if name != project_code || owner.as_deref() != Some(self.owner.as_str()) {
            return Err(ForgeError::ForeignRepository { name });
        }
        if body.private != Some(true) {
            return Err(ForgeError::NotPrivate { name });
        }
        Ok((
            ForgeRepository { url, name },
            body.archived == Some(true),
            body.empty,
        ))
    }

    /// Verify the forge's description of a repository before adopting it.
    async fn verified_with_empty(
        &self,
        project_code: &str,
        response: reqwest::Response,
        action: &'static str,
        active_only: bool,
    ) -> Result<(ForgeRepository, Option<bool>), ForgeError> {
        let (repository, archived, empty) = self
            .verified_with_archived(project_code, response, action)
            .await?;
        if active_only && archived {
            return Err(ForgeError::Unsupported(
                "maintenance requires an active repository",
            ));
        }
        Ok((repository, empty))
    }

    /// Read the repository with its archived flag, without the active-only
    /// refusal, so a reopen can decide whether a write is needed at all.
    async fn archived_state(
        &self,
        project_code: &str,
    ) -> Result<Option<(ForgeRepository, bool)>, ForgeError> {
        let action = "finding repository";
        let response = self
            .request(self.http.get(self.repo_url(project_code)?))
            .await?
            .send()
            .await;
        let response = match response {
            Ok(response) if response.status().as_u16() == 404 => return Ok(None),
            other => Self::checked(other, action)?,
        };
        self.verified_with_archived(project_code, response, action)
            .await
            .map(Some)
            .map(|some| some.map(|(repository, archived, _)| (repository, archived)))
    }

    async fn lookup_with_empty(
        &self,
        project_code: &str,
        active_only: bool,
    ) -> Result<Option<(ForgeRepository, Option<bool>)>, ForgeError> {
        let action = "finding repository";
        let response = self
            .request(self.http.get(self.repo_url(project_code)?))
            .await?
            .send()
            .await;
        let response = match response {
            Ok(response) if response.status().as_u16() == 404 => return Ok(None),
            other => Self::checked(other, action)?,
        };
        self.verified_with_empty(project_code, response, action, active_only)
            .await
            .map(Some)
    }

    pub async fn lookup(
        &self,
        project_code: &str,
        active_only: bool,
    ) -> Result<Option<ForgeRepository>, ForgeError> {
        Ok(self
            .lookup_with_empty(project_code, active_only)
            .await?
            .map(|(repo, _)| repo))
    }

    /// Inspect a private Project repository, including an archived one. A
    /// missing default branch alone cannot prove that a repository is empty.
    pub async fn repository_is_empty(
        &self,
        project_code: &str,
    ) -> Result<Option<bool>, ForgeError> {
        let Some((repo, empty)) = self.lookup_with_empty(project_code, false).await? else {
            return Ok(None);
        };
        if !self.verify_repository_url(project_code, &repo.url) {
            return Err(ForgeError::ForeignRepository { name: repo.name });
        }
        empty.map(Some).ok_or(ForgeError::Unsupported(
            "Forgejo omitted repository emptiness",
        ))
    }

    /// Inventory the complete visible Firm organization for repository backup.
    #[cfg(feature = "git-bundle")]
    pub async fn backup_inventory(
        &self,
    ) -> Result<std::collections::BTreeMap<String, BackupRepository>, ForgeError> {
        const PAGE_SIZE: usize = 50;
        let action = "reading Forgejo backup inventory";
        let mut inventory = std::collections::BTreeMap::new();
        let mut ids = std::collections::BTreeSet::new();
        for page in 1.. {
            let response = self
                .request(self.http.get(format!(
                    "{}/orgs/{}/repos?page={page}&limit={PAGE_SIZE}",
                    self.api_base, self.owner
                )))
                .await?
                .send()
                .await;
            let response = Self::checked(response, action)?;
            let total = response
                .headers()
                .get("x-total-count")
                .and_then(|total| total.to_str().ok()?.parse::<usize>().ok());
            let rows = response
                .json::<Vec<RepositoryBody>>()
                .await
                .map_err(|source| ForgeError::Response { action, source })?;
            for row in rows {
                let name = row.name.clone().ok_or(ForgeError::Unsupported(
                    "Forgejo backup inventory lacks repository names",
                ))?;
                let identity = self.backup_identity(&name, row)?;
                if !ids.insert(identity.id) || inventory.insert(name, identity).is_some() {
                    return Err(ForgeError::Unsupported(
                        "duplicate Forgejo backup inventory",
                    ));
                }
            }
            // Forgejo drops repositories the credential cannot see after it cuts
            // each page, so a short or empty page is not the last one.
            let total = total.ok_or(ForgeError::Unsupported(
                "Forgejo backup inventory lacks a repository total",
            ))?;
            if page * PAGE_SIZE >= total {
                return Ok(inventory);
            }
        }
        Err(ForgeError::Unsupported(
            "Forgejo backup inventory did not terminate",
        ))
    }

    /// Recheck a capture's exact repository before and after reading Git refs.
    #[cfg(feature = "git-bundle")]
    pub async fn backup_repository(&self, code: &str) -> Result<BackupRepository, ForgeError> {
        let action = "confirming Forgejo backup repository identity";
        let response = self
            .request(self.http.get(self.repo_url(code)?))
            .await?
            .send()
            .await;
        let row = Self::checked(response, action)?
            .json::<RepositoryBody>()
            .await
            .map_err(|source| ForgeError::Response { action, source })?;
        self.backup_identity(code, row)
    }

    #[cfg(feature = "git-bundle")]
    fn backup_identity(
        &self,
        code: &str,
        row: RepositoryBody,
    ) -> Result<BackupRepository, ForgeError> {
        if row.name.as_deref() != Some(code)
            || row.owner.and_then(|owner| owner.login).as_deref() != Some(self.owner.as_str())
            || !row
                .html_url
                .is_some_and(|url| self.verify_repository_url(code, &url))
        {
            return Err(ForgeError::ForeignRepository {
                name: code.to_owned(),
            });
        }
        if row.private != Some(true) {
            return Err(ForgeError::NotPrivate {
                name: code.to_owned(),
            });
        }
        match (row.id, row.empty) {
            (Some(id), Some(empty)) if id > 0 => Ok(BackupRepository { id, empty }),
            _ => Err(ForgeError::Unsupported(
                "Forgejo backup repository identity is incomplete",
            )),
        }
    }

    async fn branch(&self, project_code: &str) -> Result<Option<BranchCommit>, ForgeError> {
        let action = "reading the default branch";
        let url = format!("{}/branches/{DEFAULT_BRANCH}", self.repo_url(project_code)?);
        let response = self.request(self.http.get(url)).await?.send().await;
        let response = match response {
            // A missing repository and an empty one both have no branch.
            Ok(response) if response.status().as_u16() == 404 => return Ok(None),
            other => Self::checked(other, action)?,
        };
        Ok(Some(
            response
                .json::<BranchBody>()
                .await
                .map_err(|source| ForgeError::Response { action, source })?
                .commit,
        ))
    }
}

impl ForgejoForge {
    /// Whether the commit `sha` carries `tree_digest` in its trailer.
    async fn commit_binds_tree(
        &self,
        project_code: &str,
        sha: &str,
        tree_digest: &str,
    ) -> Result<bool, ForgeError> {
        let action = "reading the head commit";
        let url = format!("{}/git/commits/{sha}", self.repo_url(project_code)?);
        let response = Self::checked(self.request(self.http.get(url)).await?.send().await, action)?;
        let body = response
            .json::<GitCommitBody>()
            .await
            .map_err(|source| ForgeError::Response { action, source })?;
        Ok(body
            .commit
            .and_then(|commit| commit.message)
            .is_some_and(|message| message_binds_tree(&message, tree_digest)))
    }

    /// The head commit if it already holds this tree; refuses other source.
    async fn applied(
        &self,
        project_code: &str,
        tree_digest: &str,
    ) -> Result<Option<String>, ForgeError> {
        let Some(head) = self.head_commit_sha(project_code).await? else {
            return Ok(None);
        };
        if self
            .commit_binds_tree(project_code, &head, tree_digest)
            .await?
        {
            Ok(Some(head))
        } else {
            Err(ForgeError::RepositoryNotEmpty {
                name: project_code.to_string(),
            })
        }
    }
}

impl ForgejoForge {
    /// The single-commit URL for `sha`, refusing an id that is not a hex
    /// commit SHA before it can reach a URL path — the ref update a
    /// verified payload carries is still payload input, not a constant.
    fn commit_url(
        &self,
        project_code: &str,
        sha: &str,
        suffix: &str,
    ) -> Result<String, ForgeError> {
        let is_sha = sha.len() >= 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !is_sha {
            return Err(ForgeError::InvalidConfig("commit SHA"));
        }
        Ok(format!(
            "{}/git/commits/{sha}{suffix}",
            self.repo_url(project_code)?
        ))
    }

    /// Read one page of the Project's main-branch history through the Firm credential.
    ///
    /// # Errors
    /// Returns the provider error if the read fails.
    pub async fn commit_history_page(
        &self,
        project_code: &str,
        page: u16,
        limit: u16,
    ) -> Result<Vec<HistoryCommit>, ForgeError> {
        let action = "reading Project commit history";
        let url = format!("{}/commits", self.repo_url(project_code)?);
        let request = self
            .http
            .get(url)
            .query(&[
                ("sha", DEFAULT_BRANCH),
                ("stat", "false"),
                ("verification", "false"),
                ("files", "false"),
            ])
            .query(&[("page", page), ("limit", limit)]);
        let response = Self::checked(self.request(request).await?.send().await, action)?;
        response
            .json::<Vec<HistoryCommit>>()
            .await
            .map_err(|source| ForgeError::Response { action, source })
    }

    /// One commit's analysis-relevant facts — author, message, and the
    /// forge's own diff statistics — read through the Firm's credential.
    /// A missing commit is an error, not `None`: the journaled push named
    /// it, so a read that cannot find it is a consumption failure the
    /// journal replays.
    ///
    /// # Errors
    /// [`ForgeError`] when the SHA is malformed or the read fails.
    pub async fn commit_detail(
        &self,
        project_code: &str,
        sha: &str,
    ) -> Result<PushCommit, ForgeError> {
        let action = "reading a pushed commit";
        let response = Self::checked(
            self.request(self.http.get(self.commit_url(project_code, sha, "")?))
                .await?
                .send()
                .await,
            action,
        )?;
        let body = response
            .json::<CommitDetailBody>()
            .await
            .map_err(|source| ForgeError::Response { action, source })?;
        let core = body.commit.unwrap_or(CommitCoreBody {
            author: None,
            message: None,
        });
        let author = core.author.unwrap_or(CommitAuthorBody {
            name: None,
            email: None,
        });
        Ok(PushCommit {
            author_name: author.name,
            author_email: author.email,
            message: core.message,
            stats: body.stats.map(|stats| CommitStats {
                insertions: stats.additions,
                deletions: stats.deletions,
            }),
        })
    }

    /// One commit's unified diff text — where a jj conflict's Git-visible
    /// markers are read. Same discipline as [`ForgejoForge::commit_detail`].
    ///
    /// # Errors
    /// [`ForgeError`] when the SHA is malformed or the read fails.
    pub async fn commit_diff(&self, project_code: &str, sha: &str) -> Result<String, ForgeError> {
        let action = "reading a pushed commit's diff";
        let response = Self::checked(
            self.request(self.http.get(self.commit_url(project_code, sha, ".diff")?))
                .await?
                .send()
                .await,
            action,
        )?;
        response
            .text()
            .await
            .map_err(|source| ForgeError::Response { action, source })
    }
}

#[async_trait]
impl ForgeService for ForgejoForge {
    async fn find_repository(
        &self,
        project_code: &str,
    ) -> Result<Option<ForgeRepository>, ForgeError> {
        self.lookup(project_code, false).await
    }

    async fn ensure_repository(&self, project_code: &str) -> Result<ForgeRepository, ForgeError> {
        if let Some(existing) = self.find_repository(project_code).await? {
            tracing::info!(
                project_code,
                outcome = "already_exists",
                "Forgejo repository provisioning completed"
            );
            return Ok(existing);
        }
        let action = "creating repository";
        let created = self
            .request(
                self.http
                    .post(format!("{}/orgs/{}/repos", self.api_base, self.owner))
                    .json(&CreateRepository {
                        name: project_code,
                        private: true,
                        auto_init: false,
                        default_branch: DEFAULT_BRANCH,
                    }),
            )
            .await?
            .send()
            .await;
        if created
            .as_ref()
            .is_ok_and(|response| response.status().as_u16() == 409)
        {
            // Another writer created it first: adopt only after verifying it.
            return self
                .find_repository(project_code)
                .await?
                .ok_or(ForgeError::Api {
                    action,
                    status: 409,
                });
        }
        let response = Self::checked(created, action)?;
        let repository = self
            .verified_with_empty(project_code, response, action, false)
            .await
            .map(|(repo, _)| repo)?;
        tracing::info!(
            project_code,
            outcome = "created",
            "Forgejo repository provisioning completed"
        );
        Ok(repository)
    }

    async fn head_commit_sha(&self, project_code: &str) -> Result<Option<String>, ForgeError> {
        Ok(self.branch(project_code).await?.map(|commit| commit.id))
    }

    async fn head_commit_committed_at(
        &self,
        project_code: &str,
    ) -> Result<Option<String>, ForgeError> {
        Ok(self
            .branch(project_code)
            .await?
            .and_then(|commit| commit.timestamp))
    }

    async fn delete_repository(&self, project_code: &str) -> Result<(), ForgeError> {
        let response = self
            .request(self.http.delete(self.repo_url(project_code)?))
            .await?
            .send()
            .await;
        Self::checked(response, "deleting repository")?;
        Ok(())
    }

    /// ENG-1498: reopen an archived Project repository. Forgejo unarchives
    /// through the same repository PATCH that archives; an already active
    /// repository needs no write, and the read-back refuses a forge that
    /// did not confirm the flag cleared.
    async fn unarchive_repository(&self, project_code: &str) -> Result<bool, ForgeError> {
        let Some((existing, archived)) = self.archived_state(project_code).await? else {
            return Ok(false);
        };
        if !archived {
            return Ok(false);
        }
        let action = "unarchiving repository";
        let response = self
            .request(
                self.http
                    .patch(self.repo_url(project_code)?)
                    .json(&serde_json::json!({ "archived": false })),
            )
            .await?
            .send()
            .await;
        Self::checked(response, action)?;
        let reopened = self
            .lookup(project_code, true)
            .await?
            .is_some_and(|repository| repository.url == existing.url);
        if reopened {
            tracing::info!(project_code, "Forgejo Project repository reopened");
        }
        Ok(reopened)
    }

    async fn read_file(
        &self,
        project_code: &str,
        path: &str,
    ) -> Result<Option<String>, ForgeError> {
        self.read_file_at(project_code, path, None).await
    }

    async fn initialize_source(
        &self,
        project_code: &str,
        files: &BTreeMap<String, String>,
        tree_digest: &str,
        message: &str,
    ) -> Result<String, ForgeError> {
        if let Some(head) = self.applied(project_code, tree_digest).await? {
            return Ok(head);
        }
        let action = "writing initial source";
        let body = ChangeFiles {
            branch: DEFAULT_BRANCH,
            message: format!("{message}\n\n{SOURCE_TREE_TRAILER} {tree_digest}"),
            files: files
                .iter()
                .map(|(path, text)| ChangeFile {
                    operation: "create",
                    path,
                    content: base64::engine::general_purpose::STANDARD.encode(text.as_bytes()),
                })
                .collect(),
        };
        let url = format!("{}/contents", self.repo_url(project_code)?);
        let written = self
            .request(self.http.post(url).json(&body))
            .await?
            .send()
            .await;
        let outcome = match Self::checked(written, action) {
            Ok(response) => response
                .json::<ChangeFilesReply>()
                .await
                .ok()
                .and_then(|reply| reply.commit)
                .and_then(|commit| commit.sha),
            Err(error @ (ForgeError::Authentication | ForgeError::Api { status: 403, .. })) => {
                return Err(error)
            }
            // The write may have landed before the failure; the head settles it.
            Err(error) => {
                tracing::warn!(%error, project_code, "initial source write outcome unknown");
                None
            }
        };
        match self.applied(project_code, tree_digest).await? {
            Some(head) if outcome.as_deref().is_none_or(|sha| sha == head) => Ok(head),
            Some(_) => Err(ForgeError::Api {
                action,
                status: 409,
            }),
            None => Err(ForgeError::Api {
                action,
                status: 502,
            }),
        }
    }
}

impl ForgejoForge {
    async fn governance(&self, project_code: &str) -> anyhow::Result<(Forgejo, String)> {
        anyhow::ensure!(
            crate::workspace::is_valid_slug(project_code),
            "Project code must be a slug"
        );
        Ok((
            Forgejo::new(&self.root, &self.credential.read().await?)?,
            format!("{}/{project_code}", self.owner),
        ))
    }
}

#[async_trait]
impl RepositoryGovernance for ForgejoForge {
    async fn reconcile_governance(&self, project_code: &str) -> anyhow::Result<Vec<String>> {
        let (forgejo, repository) = self.governance(project_code).await?;
        forgejo
            .reconcile(&repository, REQUIRED_CHECK_CONTEXT, false)
            .await
    }

    async fn propose_file_update(
        &self,
        project_code: &str,
        update: &FileUpdate<'_>,
    ) -> anyhow::Result<UpdateProposal> {
        let (forgejo, repository) = self.governance(project_code).await?;
        forgejo
            .propose_file_update(&repository, REQUIRED_CHECK_CONTEXT, update)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::ForgejoForge;
    use crate::forge::{ForgeError, ForgeService};
    use serde_json::json;
    use wiremock::matchers::{body_json, body_partial_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn repo(owner: &str, name: &str, private: bool) -> serde_json::Value {
        json!({
            "html_url": format!("https://forge.example.test/{owner}/{name}"),
            "name": name,
            "private": private,
            "owner": { "login": owner },
        })
    }

    fn forge(server: &MockServer, firm: &str) -> ForgejoForge {
        ForgejoForge::new(&server.uri(), firm, "synthetic-token").unwrap()
    }

    #[tokio::test]
    async fn a_failing_forge_names_the_identity_and_commit_reads_and_proposes_nothing() {
        use crate::forgejo_governance::{FileUpdate, RepositoryGovernance};

        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let forge = forge(&server, "acme-law");
        let sha = "a".repeat(40);
        assert!(matches!(
            forge.can_create_repository().await,
            Err(ForgeError::Api { action, status: 500 })
                if action == "reading the Forgejo token identity"
        ));
        assert!(matches!(
            forge.commit_detail("sample-estate", &sha).await,
            Err(ForgeError::Api { action, status: 500 }) if action == "reading a pushed commit"
        ));
        assert!(matches!(
            forge.commit_diff("sample-estate", &sha).await,
            Err(ForgeError::Api { action, status: 500 })
                if action == "reading a pushed commit's diff"
        ));
        let update = FileUpdate {
            branch: "navigator/skills",
            path: "AGENTS.md",
            content: "synthetic",
            expected_content: None,
            message: "Update the synthetic file",
            title: "Update the synthetic file",
            body: "",
        };
        let refused = forge
            .propose_file_update("../other", &update)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), "Project code must be a slug");
        assert!(forge
            .propose_file_update("sample-estate", &update)
            .await
            .is_err());
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method == "GET"));
    }

    #[tokio::test]
    async fn rules_reader_sends_only_the_projected_grant_for_the_bound_private_repository() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let forge = MockServer::start().await;
        let mount = tempfile::tempdir().unwrap();
        let binding = json!({
            "origin": forge.uri(), "issuer": "https://issuer.example.test",
            "subject": "test-worker", "audience": "rules-reader",
            "service_account_uid": "6e608601-5fd5-4486-8ef1-02484a475d34",
            "repository": "sample-firm/team-rules"
        });
        std::fs::write(mount.path().join("binding.json"), binding.to_string()).unwrap();
        let now = chrono::Utc::now().timestamp();
        let claims = json!({
            "iss": binding["issuer"], "sub": binding["subject"],
            "aud": [binding["audience"].clone()], "iat": now, "exp": now + 590,
            "kubernetes.io": { "serviceaccount": { "uid": binding["service_account_uid"] } }
        });
        let token = format!(
            "fixture.{}.fixture",
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        std::fs::write(mount.path().join("token"), &token).unwrap();
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/sample-firm/team-rules"))
            .and(header("authorization", format!("token {token}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "name": "team-rules", "owner": { "login": "sample-firm" }, "private": true,
                "html_url": format!("{}/sample-firm/team-rules", forge.uri())
            })))
            .expect(1)
            .mount(&forge)
            .await;
        assert!(ForgejoForge::verify_rules_repository(
            &forge.uri(),
            "sample-firm",
            "team-rules",
            mount.path(),
        )
        .await
        .unwrap());
        assert!(!ForgejoForge::verify_rules_repository(
            &forge.uri(),
            "sample-firm",
            "second-private",
            mount.path(),
        )
        .await
        .unwrap());
        std::fs::remove_file(mount.path().join("token")).unwrap();
        assert!(matches!(
            ForgejoForge::verify_rules_repository(
                &forge.uri(),
                "sample-firm",
                "team-rules",
                mount.path(),
            )
            .await,
            Err(ForgeError::InvalidConfig(_))
        ));
        assert_eq!(forge.received_requests().await.unwrap().len(), 1);
    }

    #[cfg(feature = "git-bundle")]
    #[tokio::test]
    async fn organization_backup_inventory_refuses_duplicate_repository_identities() {
        let server = MockServer::start().await;
        let repository = |name: &str| {
            serde_json::json!({
                "id": 42, "name": name, "owner": {"login": "firm-a"},
                "html_url": format!("{}/firm-a/{name}", server.uri()),
                "private": true, "empty": false, "archived": true
            })
        };
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/firm-a/repos"))
            .respond_with(ResponseTemplate::new(200).set_body_json([
                repository("closed-project"),
                repository("unrelated-project"),
            ]))
            .mount(&server)
            .await;
        let forge = ForgejoForge::new(&server.uri(), "firm-a", "synthetic-token").unwrap();
        assert!(forge.backup_inventory().await.is_err());
    }

    #[tokio::test]
    async fn backup_inventory_requires_explicit_emptiness_from_the_verified_repository() {
        let server = MockServer::start().await;
        let forge = forge(&server, "firm-a");
        for (code, empty) in [
            ("empty-project", Some(true)),
            ("project-with-refs", Some(false)),
            ("unknown-project", None),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/api/v1/repos/firm-a/{code}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "html_url": format!("{}/firm-a/{code}", server.uri()),
                    "name": code, "owner": {"login":"firm-a"}, "private": true,
                    "archived": true, "empty": empty,
                })))
                .expect(1)
                .mount(&server)
                .await;
        }
        assert_eq!(
            forge.repository_is_empty("empty-project").await.unwrap(),
            Some(true)
        );
        assert_eq!(
            forge
                .repository_is_empty("project-with-refs")
                .await
                .unwrap(),
            Some(false)
        );
        assert!(forge.repository_is_empty("unknown-project").await.is_err());
        assert_eq!(
            forge.repository_is_empty("absent-project").await.unwrap(),
            None
        );
    }

    #[cfg(feature = "forge-sync")]
    #[tokio::test]
    async fn scoped_git_access_is_bound_to_the_project_without_an_account_lookup() {
        let server = MockServer::start().await;
        let source = forge(&server, "sample-firm");
        let (url, token) = source.git_access("sample-project").await.unwrap();
        assert_eq!(
            url,
            format!("{}/sample-firm/sample-project.git", server.uri())
        );
        assert_eq!(token, "synthetic-token");
        assert!(source.git_access("../elsewhere").await.is_err());
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[test]
    fn mirror_url_must_belong_to_the_configured_forge_root() {
        let forge = ForgejoForge::new(
            "https://forge.example.test/git/",
            "sample-firm",
            "synthetic-token",
        )
        .unwrap();
        assert!(forge.verify_repository_url(
            "sample-matter",
            "https://forge.example.test/git/sample-firm/sample-matter.git",
        ));
        for url in [
            "https://other.example.test/git/sample-firm/sample-matter",
            "https://forge.example.test/other/sample-firm/sample-matter",
            "https://forge.example.test/git/sample-firm/sample-matter?access=unexpected",
            "not a repository url",
        ] {
            assert!(!forge.verify_repository_url("sample-matter", url));
        }
        assert!(
            ForgejoForge::new("http://localhost.example.test", "sample-firm", "fixture").is_err()
        );
    }

    #[tokio::test]
    async fn governance_repairs_the_firms_project_repository_with_the_gate_check() {
        use crate::forgejo_governance::{Policy, RepositoryGovernance, REQUIRED_CHECK_CONTEXT};
        let server = MockServer::start().await;
        let api = "/api/v1/repos/acme-law/sample-estate";
        let mut governed = Policy::repository();
        governed["private"] = true.into();
        governed["allow_manual_merge"] = false.into();
        let main = Policy::new(REQUIRED_CHECK_CONTEXT).unwrap().branch();
        // Drifted on the first read; governed once written.
        for (route, before, after) in [
            (api.to_string(), json!({"private": true}), governed),
            (
                format!("{api}/branch_protections"),
                json!([]),
                json!([main.clone()]),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(route.clone()))
                .respond_with(ResponseTemplate::new(200).set_body_json(before))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(200).set_body_json(after))
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path(format!("{api}/branch_protections/main")))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{api}/branch_protections/main")))
            .respond_with(ResponseTemplate::new(200).set_body_json(main))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{api}/branch_protections")))
            .and(body_partial_json(json!({
                "rule_name": "main", "enable_push": false, "require_signed_commits": true,
                "apply_to_admins": true, "status_check_contexts": ["gate / gate (pull_request)"],
            })))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(api))
            .and(body_partial_json(
                json!({"allow_squash_merge": true, "allow_merge_commits": false}),
            ))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let drift = forge(&server, "acme-law")
            .reconcile_governance("sample-estate")
            .await
            .unwrap();
        assert!(drift.contains(&"main.enable_push".to_string()), "{drift:?}");
        assert!(drift.contains(&"repository.allow_squash_merge".to_string()));
        assert!(forge(&server, "acme-law")
            .reconcile_governance("../other")
            .await
            .is_err());
    }

    #[tokio::test]
    // The wiremock narrative reads best linearly: mount the seed and govern
    // protocols in order, drive the flow, then assert the write ordering.
    #[allow(clippy::too_many_lines)]
    async fn provisioning_seeds_an_empty_repository_before_it_governs_main() {
        use crate::forge::SOURCE_TREE_TRAILER;
        use crate::forgejo_governance::{Policy, RepositoryGovernance, REQUIRED_CHECK_CONTEXT};
        let server = MockServer::start().await;
        let api = "/api/v1/repos/firm-a/matter-9";
        let sha = "5eed5eed5eed5eed5eed5eed5eed5eed5eed5eed";
        let digest = "e".repeat(64);
        let mut governed = Policy::repository();
        governed["private"] = true.into();
        governed["allow_manual_merge"] = false.into();
        let main = Policy::new(REQUIRED_CHECK_CONTEXT).unwrap().branch();

        // ensure: nothing there yet, then the Firm namespace creation, then
        // the governance reads — drifted first, governed once written.
        Mock::given(method("GET"))
            .and(path(api.to_string()))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(api.to_string()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"private": true})))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(api))
            .respond_with(ResponseTemplate::new(200).set_body_json(governed.clone()))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/orgs/firm-a/repos"))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(repo("firm-a", "matter-9", true)),
            )
            .expect(1)
            .mount(&server)
            .await;

        // Seed: an empty main takes the scaffold as a direct contents write.
        Mock::given(method("GET"))
            .and(path(format!("{api}/branches/main")))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{api}/branches/main")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "commit": { "id": sha, "timestamp": "2026-10-31T00:00:00Z" }
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{api}/git/commits/{sha}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "commit": { "message": format!("Initialize project source\n\n{SOURCE_TREE_TRAILER} {digest}") }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{api}/contents")))
            .and(body_partial_json(json!({ "branch": "main" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "commit": { "sha": sha }
            })))
            .expect(1)
            .mount(&server)
            .await;

        // Govern: the same payloads the policy module's own tests pin.
        Mock::given(method("GET"))
            .and(path(format!("{api}/branch_protections")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{api}/branch_protections")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([main.clone()])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{api}/branch_protections/main")))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{api}/branch_protections/main")))
            .respond_with(ResponseTemplate::new(200).set_body_json(main.clone()))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{api}/branch_protections")))
            .and(body_partial_json(json!({
                "rule_name": "main", "enable_push": false, "require_signed_commits": true,
                "apply_to_admins": true, "status_check_contexts": ["gate / gate (pull_request)"],
            })))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(api))
            .and(body_partial_json(
                json!({"allow_squash_merge": true, "allow_merge_commits": false}),
            ))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let forge = forge(&server, "firm-a");
        let created = forge.ensure_repository("matter-9").await.unwrap();
        assert_eq!(created.url, "https://forge.example.test/firm-a/matter-9");

        let mut files = std::collections::BTreeMap::new();
        files.insert("navigator.yaml".to_string(), "kind: project\n".to_string());
        let head = forge
            .initialize_source("matter-9", &files, &digest, "Initialize project source")
            .await
            .unwrap();
        assert_eq!(head, sha);

        let drift = forge.reconcile_governance("matter-9").await.unwrap();
        assert!(drift.contains(&"main.enable_push".to_string()), "{drift:?}");

        let requests = server.received_requests().await.expect("recorded requests");
        let index_of = |verb: &str, route: &str| {
            requests
                .iter()
                .position(|request| request.method.as_str() == verb && request.url.path() == route)
                .unwrap_or_else(|| panic!("{verb} {route} was never received"))
        };
        assert!(
            index_of("POST", &format!("{api}/contents"))
                < index_of("POST", &format!("{api}/branch_protections")),
            "the scaffold is written to main before the protection that would refuse a direct write to it"
        );
    }

    #[test]
    fn a_client_refuses_plaintext_hosts_blank_tokens_and_bad_namespaces() {
        assert!(ForgejoForge::new("http://forge.example.test", "firm", "t").is_err());
        assert!(ForgejoForge::new("https://forge.example.test", "Firm A", "t").is_err());
        assert!(ForgejoForge::new("https://forge.example.test", "firm", " ").is_err());
        let forge = ForgejoForge::new("https://forge.example.test/", "firm-a", "secret").unwrap();
        assert!(!format!("{forge:?}").contains("secret"));
    }

    #[test]
    fn a_client_admits_loopback_and_cluster_internal_http_but_not_the_public_web() {
        let loopback = ForgejoForge::new("http://127.0.0.1:8080/", "firm-a", "t").unwrap();
        assert_eq!(loopback.api_base, "http://127.0.0.1:8080/api/v1");
        let in_cluster = ForgejoForge::new(
            "http://navigator-forgejo.navigator.svc.cluster.local:3000",
            "firm-a",
            "t",
        )
        .unwrap();
        assert_eq!(
            in_cluster.api_base,
            "http://navigator-forgejo.navigator.svc.cluster.local:3000/api/v1"
        );
        // A bare in-cluster short name would ride the pod's DNS search
        // path — fine for a dial, but the root URL must name the boundary
        // it trusts explicitly.
        assert!(ForgejoForge::new("http://navigator-forgejo", "firm-a", "t").is_err());
    }

    #[tokio::test]
    async fn ensure_creates_a_private_repository_in_the_firms_namespace() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/matter-1"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/orgs/firm-a/repos"))
            .and(header("authorization", "token synthetic-token"))
            .and(body_json(json!({
                "name": "matter-1",
                "private": true,
                "auto_init": false,
                "default_branch": "main",
            })))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(repo("firm-a", "matter-1", true)),
            )
            .expect(1)
            .mount(&server)
            .await;
        let created = forge(&server, "firm-a")
            .ensure_repository("matter-1")
            .await
            .unwrap();
        assert_eq!(created.url, "https://forge.example.test/firm-a/matter-1");
    }

    #[tokio::test]
    async fn adoption_requires_private_same_owner_same_name() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/public-matter"))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo(
                "firm-a",
                "public-matter",
                false,
            )))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/moved-matter"))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo(
                "firm-b",
                "moved-matter",
                true,
            )))
            .mount(&server)
            .await;
        let forge = forge(&server, "firm-a");
        assert!(matches!(
            forge.ensure_repository("public-matter").await,
            Err(ForgeError::NotPrivate { .. })
        ));
        assert!(matches!(
            forge.ensure_repository("moved-matter").await,
            Err(ForgeError::ForeignRepository { .. })
        ));
    }

    #[tokio::test]
    async fn a_create_race_adopts_only_after_verification() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/matter-2"))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/orgs/firm-a/repos"))
            .respond_with(ResponseTemplate::new(409))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/matter-2"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(repo("firm-a", "matter-2", true)),
            )
            .mount(&server)
            .await;
        let adopted = forge(&server, "firm-a")
            .ensure_repository("matter-2")
            .await
            .unwrap();
        assert_eq!(adopted.name, "matter-2");
    }

    #[tokio::test]
    async fn an_empty_repository_has_no_head_and_a_populated_one_reports_it() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/empty/branches/main"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/full/branches/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "commit": { "id": "a".repeat(40), "timestamp": "2026-10-18T10:00:00Z" }
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/full/raw/navigator.yaml"))
            .respond_with(ResponseTemplate::new(200).set_body_string("code: full\n"))
            .mount(&server)
            .await;
        let forge = forge(&server, "firm-a");
        assert_eq!(forge.head_commit_sha("empty").await.unwrap(), None);
        assert_eq!(
            forge.head_commit_sha("full").await.unwrap(),
            Some("a".repeat(40))
        );
        assert_eq!(
            forge
                .head_commit_committed_at("full")
                .await
                .unwrap()
                .as_deref(),
            Some("2026-10-18T10:00:00Z")
        );
        assert_eq!(
            forge
                .read_file("full", "navigator.yaml")
                .await
                .unwrap()
                .as_deref(),
            Some("code: full\n")
        );
        assert_eq!(
            forge.read_file("empty", "navigator.yaml").await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn initial_source_is_written_once_and_a_lost_reply_is_settled_by_the_head() {
        use std::collections::BTreeMap;
        let server = MockServer::start().await;
        let digest = "d".repeat(64);
        let sha = "c".repeat(40);
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/matter-4/branches/main"))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        // The write lands but its reply is lost.
        Mock::given(method("POST"))
            .and(path("/api/v1/repos/firm-a/matter-4/contents"))
            .respond_with(ResponseTemplate::new(504))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/matter-4/branches/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "commit": { "id": sha, "timestamp": "2026-10-18T10:00:00Z" }
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/api/v1/repos/firm-a/matter-4/git/commits/{sha}"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "commit": { "message": format!("Initialize source\n\nSource-Tree: {digest}") }
            })))
            .mount(&server)
            .await;
        let files: BTreeMap<String, String> =
            [("navigator.yaml".to_string(), "version: 1\n".to_string())].into();
        let forge = forge(&server, "firm-a");
        assert_eq!(
            forge
                .initialize_source("matter-4", &files, &digest, "Initialize source")
                .await
                .unwrap(),
            sha
        );
        // A replay recognizes the applied tree and writes nothing more.
        assert_eq!(
            forge
                .initialize_source("matter-4", &files, &digest, "Initialize source")
                .await
                .unwrap(),
            sha
        );
        // Different source is never replaced.
        assert!(matches!(
            forge
                .initialize_source("matter-4", &files, &"e".repeat(64), "Initialize source")
                .await,
            Err(ForgeError::RepositoryNotEmpty { .. })
        ));
    }

    #[tokio::test]
    async fn preview_reads_the_token_accounts_organization_creation_permission() {
        let server = MockServer::start().await;
        for allowed in [false, true] {
            Mock::given(method("GET"))
                .and(wiremock::matchers::header(
                    "authorization",
                    "token synthetic-token",
                ))
                .and(path("/api/v1/user"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"login":"operator"})),
                )
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(wiremock::matchers::header(
                    "authorization",
                    "token synthetic-token",
                ))
                .and(path("/api/v1/users/operator/orgs/firm-a/permissions"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"can_create_repository":allowed})),
                )
                .expect(1)
                .mount(&server)
                .await;
            assert_eq!(
                forge(&server, "firm-a")
                    .can_create_repository()
                    .await
                    .unwrap(),
                allowed
            );
            server.verify().await;
            server.reset().await;
        }
    }

    /// A token outside the Firm organization reads as unable to create
    /// repositories, not as a provider failure.
    #[tokio::test]
    async fn a_token_outside_the_organization_cannot_create_repositories() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"login":"operator"})),
            )
            .mount(&server)
            .await;
        assert!(!forge(&server, "firm-a")
            .can_create_repository()
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn a_rejected_credential_is_an_authentication_failure() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/matter-3"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        assert!(matches!(
            forge(&server, "firm-a").find_repository("matter-3").await,
            Err(ForgeError::Authentication)
        ));
        assert!(matches!(
            forge(&server, "firm-a").find_repository("../escape").await,
            Err(ForgeError::InvalidConfig(_))
        ));
    }

    /// ENG-1498: a recorded repository the forge reports as archived reopens
    /// through the repository PATCH and reads back active; an active or
    /// absent repository needs no reopen, and a read-back that still
    /// reports archived is not a reopen.
    #[tokio::test]
    // The wiremock narrative reads best linearly: mount, drive, verify —
    // four sub-cases in one test.
    #[allow(clippy::too_many_lines)]
    async fn an_archived_repository_is_reopened_and_read_back_active() {
        let repository = |server: &MockServer, archived: bool| {
            json!({
                "html_url": format!("{}/firm-a/matter-9", server.uri()),
                "name": "matter-9", "owner": {"login": "firm-a"},
                "private": true, "archived": archived,
            })
        };
        let archived = async |server: &MockServer, up_to: u64| {
            let mut mock = Mock::given(method("GET"))
                .and(path("/api/v1/repos/firm-a/matter-9"))
                .respond_with(ResponseTemplate::new(200).set_body_json(repository(server, true)));
            mock = if up_to == 0 {
                mock
            } else {
                mock.up_to_n_times(up_to)
            };
            mock.mount(server).await;
        };
        let active = async |server: &MockServer| {
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/firm-a/matter-9"))
                .respond_with(ResponseTemplate::new(200).set_body_json(repository(server, false)))
                .mount(server)
                .await;
        };
        let patch = async |server: &MockServer, expect: u64| {
            Mock::given(method("PATCH"))
                .and(path("/api/v1/repos/firm-a/matter-9"))
                .and(body_partial_json(json!({"archived": false})))
                .respond_with(ResponseTemplate::new(200))
                .expect(expect)
                .mount(server)
                .await;
        };

        // Archived: the PATCH clears the flag and the read-back confirms.
        let server = MockServer::start().await;
        archived(&server, 1).await;
        active(&server).await;
        patch(&server, 1).await;
        assert!(forge(&server, "firm-a")
            .unarchive_repository("matter-9")
            .await
            .unwrap());
        server.verify().await;

        // Already active: no reopen write.
        let server = MockServer::start().await;
        active(&server).await;
        patch(&server, 0).await;
        assert!(!forge(&server, "firm-a")
            .unarchive_repository("matter-9")
            .await
            .unwrap());
        server.verify().await;

        // Absent: nothing to reopen.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/matter-9"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        patch(&server, 0).await;
        assert!(!forge(&server, "firm-a")
            .unarchive_repository("matter-9")
            .await
            .unwrap());
        server.verify().await;

        // The forge confirms the PATCH but keeps reporting archived: the
        // read-back refuses, so the reopen is not reported.
        let server = MockServer::start().await;
        archived(&server, 0).await;
        patch(&server, 1).await;
        assert!(forge(&server, "firm-a")
            .unarchive_repository("matter-9")
            .await
            .is_err());
        server.verify().await;
    }

    #[tokio::test]
    async fn commit_reads_follow_history_detail_and_diff() {
        use wiremock::matchers::query_param;
        let server = MockServer::start().await;
        let base = "/api/v1/repos/sample-firm/sample-project";
        let sha = "a".repeat(40);
        Mock::given(method("GET"))
            .and(path(format!("{base}/commits")))
            .and(query_param("sha", "main"))
            .and(query_param("page", "2"))
            .and(query_param("limit", "5"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "sha": sha,
                "commit": {
                    "message": "Record the filing\n\nLonger body.",
                    "author": { "date": "2026-01-02T03:04:05Z", "name": "Sample Lawyer" }
                }
            }])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/git/commits/{sha}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "commit": { "author": { "name": "Sample Lawyer", "email": "lawyer@example.test" },
                            "message": "Record the filing" },
                "stats": { "additions": 3, "deletions": 1 }
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/git/commits/{sha}.diff")))
            .respond_with(ResponseTemplate::new(200).set_body_string("diff --git a/x b/x\n"))
            .mount(&server)
            .await;
        let source = forge(&server, "sample-firm");

        let history = source
            .commit_history_page("sample-project", 2, 5)
            .await
            .unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].subject(), "Record the filing");
        assert_eq!(history[0].author(), "Sample Lawyer");
        assert_eq!(history[0].date().to_rfc3339(), "2026-01-02T03:04:05+00:00");

        let detail = source.commit_detail("sample-project", &sha).await.unwrap();
        assert_eq!(detail.author_email.as_deref(), Some("lawyer@example.test"));
        assert_eq!(
            detail
                .stats
                .map(|stats| (stats.insertions, stats.deletions)),
            Some((3, 1))
        );
        assert!(source
            .commit_diff("sample-project", &sha)
            .await
            .unwrap()
            .starts_with("diff --git"));
        assert!(matches!(
            source.commit_diff("sample-project", "not-a-sha").await,
            Err(ForgeError::InvalidConfig("commit SHA"))
        ));
    }

    #[tokio::test]
    async fn file_and_directory_reads_pin_a_revision_and_treat_absence_as_empty() {
        use wiremock::matchers::query_param;
        let server = MockServer::start().await;
        let base = "/api/v1/repos/sample-firm/sample-project";
        let sha = "a".repeat(40);
        Mock::given(method("GET"))
            .and(path(format!("{base}/raw/docs/notes.md")))
            .and(query_param("ref", sha.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_string("# Notes\n"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/contents/pointers")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "name": "lease.md", "sha": "b".repeat(40), "type": "file" },
                { "name": "exhibits", "sha": "c".repeat(40), "type": "dir" }
            ])))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(base))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        let source = forge(&server, "sample-firm");

        assert_eq!(
            source
                .read_file_at("sample-project", "/docs/notes.md", Some(&sha))
                .await
                .unwrap()
                .as_deref(),
            Some("# Notes\n")
        );
        assert_eq!(
            source
                .read_file_at("sample-project", "missing.md", None)
                .await
                .unwrap(),
            None
        );

        assert_eq!(
            source
                .directory_entries_at("sample-project", "pointers", &sha)
                .await
                .unwrap(),
            [
                ("lease.md".to_string(), true),
                ("exhibits".to_string(), false)
            ]
        );
        assert!(source
            .directory_entries_at("sample-project", "absent", &sha)
            .await
            .unwrap()
            .is_empty());
        for (directory, revision) in [
            ("", sha.as_str()),
            ("Pointers", sha.as_str()),
            ("pointers", "main"),
        ] {
            assert!(matches!(
                source
                    .directory_entries_at("sample-project", directory, revision)
                    .await,
                Err(ForgeError::InvalidConfig(_))
            ));
        }
        let pointers = source
            .pointer_directory_at("sample-project", "pointers", &sha)
            .await
            .unwrap();
        assert_eq!(pointers.len(), 2);
        assert_eq!(pointers[1].kind, "dir");
        assert!(source
            .pointer_directory_at("sample-project", "absent", &sha)
            .await
            .unwrap()
            .is_empty());

        source.delete_repository("sample-project").await.unwrap();
        assert!(matches!(
            source.delete_repository("other-project").await,
            Err(ForgeError::Api { status: 404, .. })
        ));
    }

    #[cfg(feature = "git-bundle")]
    #[tokio::test]
    async fn a_projected_backup_reader_rechecks_one_repository_with_its_mounted_grant() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let server = MockServer::start().await;
        let mount = tempfile::tempdir().unwrap();
        let binding = json!({
            "origin": server.uri(), "issuer": "https://issuer.example.test",
            "subject": "test-backup", "audience": "backup-reader",
        });
        std::fs::write(mount.path().join("binding.json"), binding.to_string()).unwrap();
        let now = chrono::Utc::now().timestamp();
        let claims = json!({
            "iss": binding["issuer"], "sub": binding["subject"],
            "aud": [binding["audience"].clone()], "iat": now, "exp": now + 590,
        });
        let token = format!(
            "fixture.{}.fixture",
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        std::fs::write(mount.path().join("token"), &token).unwrap();
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/project"))
            .and(header("authorization", format!("token {token}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": 42, "name": "project", "owner": {"login": "firm-a"},
                "html_url": format!("{}/firm-a/project", server.uri()),
                "private": true, "empty": false
            })))
            .mount(&server)
            .await;
        let forge = ForgejoForge::projected(&server.uri(), "firm-a", mount.path().to_path_buf())
            .await
            .unwrap();
        assert_eq!(
            forge.backup_repository("project").await.unwrap(),
            super::BackupRepository {
                id: 42,
                empty: false
            }
        );
        assert!(matches!(
            forge.backup_repository("missing").await,
            Err(ForgeError::Api { status: 404, .. })
        ));

        std::fs::write(mount.path().join("token"), "").unwrap();
        assert!(
            ForgejoForge::projected(&server.uri(), "firm-a", mount.path().to_path_buf())
                .await
                .is_err(),
            "a blank mounted grant is refused before any request"
        );
    }

    #[cfg(feature = "git-bundle")]
    #[tokio::test]
    async fn organization_backup_inventory_reads_every_page_and_refuses_unverifiable_rows() {
        use wiremock::matchers::query_param;

        let server = MockServer::start().await;
        let row = |id: u64, name: &str| {
            json!({
                "id": id, "name": name, "owner": {"login": "firm-a"},
                "html_url": format!("{}/firm-a/{name}", server.uri()),
                "private": true, "empty": id.is_multiple_of(2)
            })
        };
        // Two repositories on the first page and all of the second are hidden
        // from the credential.
        let first: Vec<_> = (1..=48)
            .map(|id| row(id, &format!("project-{id}")))
            .collect();
        for (page, rows) in [
            ("1", first),
            ("2", Vec::new()),
            ("3", vec![row(101, "project-101")]),
        ] {
            Mock::given(method("GET"))
                .and(path("/api/v1/orgs/firm-a/repos"))
                .and(query_param("page", page))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("x-total-count", "101")
                        .set_body_json(rows),
                )
                .expect(1)
                .mount(&server)
                .await;
        }
        let inventory = forge(&server, "firm-a").backup_inventory().await.unwrap();
        assert_eq!(inventory.len(), 49);
        assert_eq!(
            inventory["project-2"],
            super::BackupRepository { id: 2, empty: true }
        );
        assert!(!inventory["project-101"].empty);

        let uncounted = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/firm-a/repos"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&uncounted)
            .await;
        assert!(matches!(
            forge(&uncounted, "firm-a").backup_inventory().await,
            Err(ForgeError::Unsupported(_))
        ));

        let mut public = row(7, "public-project");
        public["private"] = json!(false);
        let mut foreign = row(8, "foreign-project");
        foreign["owner"]["login"] = json!("firm-b");
        let mut unidentified = row(9, "unidentified-project");
        unidentified["id"] = serde_json::Value::Null;
        let mut unnamed = row(10, "unnamed-project");
        unnamed["name"] = serde_json::Value::Null;
        for (body, expected) in [
            (public, "not private"),
            (foreign, "foreign"),
            (unidentified, "incomplete"),
            (unnamed, "unnamed"),
        ] {
            let refusing = MockServer::start().await;
            let mut body = body;
            body["html_url"] = json!(body["html_url"]
                .as_str()
                .unwrap()
                .replace(&server.uri(), &refusing.uri()));
            Mock::given(method("GET"))
                .and(path("/api/v1/orgs/firm-a/repos"))
                .respond_with(ResponseTemplate::new(200).set_body_json([body]))
                .mount(&refusing)
                .await;
            let error = forge(&refusing, "firm-a")
                .backup_inventory()
                .await
                .unwrap_err();
            match (expected, error) {
                ("not private", ForgeError::NotPrivate { .. })
                | ("foreign", ForgeError::ForeignRepository { .. })
                | ("incomplete" | "unnamed", ForgeError::Unsupported(_)) => {}
                (_, other) => panic!("{expected}: {other}"),
            }
        }
    }

    #[tokio::test]
    async fn an_unreadable_or_absent_answer_names_the_read_that_failed() {
        let sha = "a".repeat(40);
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>proxy</html>"))
            .mount(&server)
            .await;
        let garbled = forge(&server, "firm-a");
        let response = |result: Result<(), ForgeError>| {
            let text = result.unwrap_err().to_string();
            text.replace("forge API returned an invalid response while ", "")
        };
        let code = "sample-estate";
        assert_eq!(
            [
                response(garbled.can_create_repository().await.map(drop)),
                response(garbled.find_repository(code).await.map(drop)),
                response(garbled.head_commit_sha(code).await.map(drop)),
                response(garbled.commit_history_page(code, 1, 5).await.map(drop)),
                response(garbled.commit_detail(code, &sha).await.map(drop)),
                response(
                    garbled
                        .directory_entries_at(code, "blobs", &sha)
                        .await
                        .map(drop)
                ),
                response(
                    garbled
                        .pointer_directory_at(code, "blobs", &sha)
                        .await
                        .map(drop)
                ),
                response(garbled.commit_binds_tree(code, &sha, "x").await.map(drop)),
            ],
            [
                "reading the Forgejo token identity",
                "finding repository",
                "reading the default branch",
                "reading Project commit history",
                "reading a pushed commit",
                "listing a repository directory",
                "listing a Pointer directory",
                "reading the head commit",
            ]
        );

        let cut = crate::test_http::truncating_origin();
        let cut = ForgejoForge::new(&cut, "firm-a", "synthetic-token").unwrap();
        assert_eq!(
            response(cut.read_file_at(code, "AGENTS.md", None).await.map(drop)),
            "reading repository file"
        );
        assert_eq!(
            response(cut.commit_diff(code, &sha).await.map(drop)),
            "reading a pushed commit's diff"
        );

        let absent =
            ForgejoForge::new(crate::test_http::DEAD_ORIGIN, "firm-a", "synthetic-token").unwrap();
        assert!(matches!(
            absent.find_repository(code).await,
            Err(ForgeError::Request {
                action: "finding repository",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn an_unreadable_permission_answer_never_reads_as_permission() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"login": "sample-bot"})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/users/sample-bot/orgs/firm-a/permissions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            forge(&server, "firm-a").can_create_repository().await,
            Err(ForgeError::Response {
                action: "reading the Firm organization permissions",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn emptiness_is_refused_for_a_repository_on_another_installation() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/sample-estate"))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo(
                "firm-a",
                "sample-estate",
                true,
            )))
            .mount(&server)
            .await;
        assert!(matches!(
            forge(&server, "firm-a").repository_is_empty("sample-estate").await,
            Err(ForgeError::ForeignRepository { name }) if name == "sample-estate"
        ));
    }

    #[cfg(feature = "git-bundle")]
    #[tokio::test]
    async fn unreadable_backup_answers_never_read_as_an_empty_inventory() {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200).set_body_json(json!("not a list")))
            .mount(&server)
            .await;
        let forge = forge(&server, "firm-a");
        assert!(matches!(
            forge.backup_inventory().await,
            Err(ForgeError::Response {
                action: "reading Forgejo backup inventory",
                ..
            })
        ));
        assert!(matches!(
            forge.backup_repository("sample-estate").await,
            Err(ForgeError::Response {
                action: "confirming Forgejo backup repository identity",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn a_projected_client_and_rules_reader_refuse_an_unbound_identity() {
        let mount = tempfile::tempdir().unwrap();
        let directory = mount.path().to_path_buf();
        assert!(matches!(
            ForgejoForge::projected("https://forge.example.test", "Not A Slug", directory).await,
            Err(ForgeError::InvalidConfig("Firm slug"))
        ));
        let binding = json!({
            "origin": "https://forge.example.test", "issuer": "https://issuer.example.test",
            "subject": "test-worker", "audience": "rules-reader",
            "repository": "sample-firm/team-rules"
        });
        std::fs::write(mount.path().join("binding.json"), binding.to_string()).unwrap();
        assert!(matches!(
            ForgejoForge::verify_rules_repository(
                "https://forge.example.test",
                "sample-firm",
                "team-rules",
                mount.path(),
            )
            .await,
            Err(ForgeError::InvalidConfig("Firm rules Forgejo identity"))
        ));
    }
}
