//! Retire managed SSH credentials removed from Navigator's key registry.
//! A dedicated workload identity can inspect accounts and revoke obsolete keys.

use std::collections::BTreeSet;
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;
use crate::forgejo_organization::{api_base, ForgejoCredential, FORGEJO_IDENTITY_DIR};

/// The Forgejo login of the dedicated key-sync service identity.
pub const NAVIGATOR_FORGEJO_KEY_SYNC_LOGIN_ENV: &str = "NAVIGATOR_FORGEJO_KEY_SYNC_LOGIN";
/// Every key Navigator writes carries this title prefix; only such keys are
/// ever removed by reconciliation.
pub const MANAGED_TITLE_PREFIX: &str = "navigator:";
/// The seat `k8s/forgejo/identity.sh` reserves as Forgejo's first site
/// administrator. Nobody signs in as it, and the key sync never runs as it.
pub const RESERVED_ADMIN_LOGIN: &str = "navigator-admin";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = concat!("neon-law-navigator/", env!("CARGO_PKG_VERSION"));
const PAGE_LIMIT: usize = 50;
/// A bound on every paged read, so a misbehaving forge cannot hold a sync open.
const MAX_PAGES: usize = 200;
/// Why a key reconciliation could not run or finish.
#[derive(Debug, thiserror::Error)]
pub enum KeySyncError {
    #[error("Forgejo key sync is misconfigured: {0}")]
    InvalidConfig(&'static str),
    #[error("the key-sync token answers as a different Forgejo identity")]
    WrongIdentity,
    #[error("Forgejo rejected the key-sync credential")]
    Authentication,
    #[error("Forgejo request failed while {action}")]
    Request {
        action: &'static str,
        #[source]
        source: reqwest::Error,
    },
    #[error("Forgejo answered {status} while {action}")]
    Api { action: &'static str, status: u16 },
    #[error("Forgejo's reply could not be read while {action}")]
    Response {
        action: &'static str,
        #[source]
        source: reqwest::Error,
    },
    #[error("more than one Forgejo account carries this email address")]
    AmbiguousAccount,
    #[error("Forgejo paged past the read bound while {action}")]
    TooManyPages { action: &'static str },
}

/// One key the forge reports on the account.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ForgeKey {
    pub id: i64,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub fingerprint: String,
}

impl ForgeKey {
    /// The fingerprint computed from the key body; the forge's own field only
    /// when the body cannot be read.
    fn computed_fingerprint(&self) -> String {
        fingerprint_of_line(&self.key).unwrap_or_else(|| self.fingerprint.clone())
    }

    fn is_managed(&self) -> bool {
        self.title.starts_with(MANAGED_TITLE_PREFIX)
    }
}

/// What reconciliation will do (or, in a dry run, would do) to one account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyPlan {
    /// Navigator-managed keys on the account that Navigator no longer holds,
    /// by forge key id and fingerprint.
    pub remove: Vec<(i64, String)>,
    /// Keys on the account Navigator neither holds nor manages, by
    /// fingerprint. Reported, never removed.
    pub drift: Vec<String>,
}

/// The outcome of one account's reconciliation, by fingerprint only — no key
/// bodies and no titles, which a person may have written freely.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct KeyReconciliation {
    pub forgejo_login: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub drift: Vec<String>,
    pub dry_run: bool,
}

/// Compare what Navigator wants with what the forge holds.
#[must_use]
pub fn plan(desired: &[String], current: &[ForgeKey]) -> KeyPlan {
    let wanted: BTreeSet<&str> = desired.iter().map(String::as_str).collect();
    let mut present = BTreeSet::new();
    let mut plan = KeyPlan::default();
    for key in current {
        let fingerprint = key.computed_fingerprint();
        let first = present.insert(fingerprint.clone());
        if wanted.contains(fingerprint.as_str()) {
            // A second managed copy of a wanted key is a duplicate to drop;
            // Forgejo refuses duplicate content, so this is defensive.
            if !first && key.is_managed() {
                plan.remove.push((key.id, fingerprint));
            }
        } else if key.is_managed() {
            plan.remove.push((key.id, fingerprint));
        } else {
            plan.drift.push(fingerprint);
        }
    }
    plan
}

/// The OpenSSH SHA-256 fingerprint (`SHA256:<unpadded base64>`) of a decoded
/// public-key blob — the same spelling `ssh-keygen -l` prints.
#[must_use]
pub fn fingerprint_of_blob(blob: &[u8]) -> String {
    let digest = Sha256::digest(blob);
    format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(digest)
    )
}

/// The fingerprint of an `<algorithm> <base64> [comment]` line, or `None`
/// when its body is not base64.
#[must_use]
pub fn fingerprint_of_line(line: &str) -> Option<String> {
    let body = line.split_whitespace().nth(1)?;
    let blob = base64::engine::general_purpose::STANDARD
        .decode(body)
        .ok()?;
    Some(fingerprint_of_blob(&blob))
}

/// A Forgejo login is safe to place in a URL path only when it is the plain
/// alphabet Forgejo itself allows.
fn is_valid_login(login: &str) -> bool {
    !login.is_empty()
        && login.len() <= 40
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[derive(Deserialize)]
struct UserBody {
    #[serde(default)]
    login: String,
    #[serde(default)]
    email: String,
}

/// The key-sync service identity's client on one Forgejo installation.
#[derive(Clone)]
pub struct ForgejoUserKeys {
    api_base: String,
    login: String,
    credential: ForgejoCredential,
    http: reqwest::Client,
}

impl std::fmt::Debug for ForgejoUserKeys {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ForgejoUserKeys")
            .field("api_base", &self.api_base)
            .field("login", &self.login)
            .field("token", &"[redacted]")
            .finish_non_exhaustive()
    }
}

impl ForgejoUserKeys {
    /// A client for the service identity `login` on the Forgejo at
    /// `root_url`.
    ///
    /// # Errors
    /// [`KeySyncError::InvalidConfig`] when the root URL is not `https` (or
    /// `http` on a loopback test host), the login is malformed or is the
    /// reserved administrator seat, or the token is blank.
    pub fn new(root_url: &str, login: &str, token: &str) -> Result<Self, KeySyncError> {
        let login = login.trim();
        if !is_valid_login(login) {
            return Err(KeySyncError::InvalidConfig(
                NAVIGATOR_FORGEJO_KEY_SYNC_LOGIN_ENV,
            ));
        }
        if login.eq_ignore_ascii_case(RESERVED_ADMIN_LOGIN) {
            return Err(KeySyncError::InvalidConfig(
                "the reserved navigator-admin seat cannot run the key sync",
            ));
        }
        if token.trim().is_empty() {
            return Err(KeySyncError::InvalidConfig(FORGEJO_IDENTITY_DIR));
        }
        Ok(Self {
            api_base: api_base(root_url)
                .map_err(|_| KeySyncError::InvalidConfig(NAVIGATOR_FORGEJO_ROOT_URL_ENV))?,
            login: login.to_string(),
            credential: ForgejoCredential::Supplied(token.trim().to_string()),
            http: reqwest::Client::new(),
        })
    }

    /// Build the client from the environment. `Ok(None)` when the deployment
    /// has not configured the key sync at all (any of the three settings
    /// unset or blank); a configured but invalid value is an error.
    ///
    /// # Errors
    /// As [`Self::new`].
    pub async fn from_lookup(
        get: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, KeySyncError> {
        let value = |name: &str| get(name).filter(|value| !value.trim().is_empty());
        match (
            value(NAVIGATOR_FORGEJO_ROOT_URL_ENV),
            value(NAVIGATOR_FORGEJO_KEY_SYNC_LOGIN_ENV),
            value(FORGEJO_IDENTITY_DIR),
        ) {
            (Some(root), Some(login), Some(dir)) => {
                let credential = ForgejoCredential::Projected {
                    directory: std::path::Path::new(&dir).join("key-revocation"),
                    origin: root.clone(),
                };
                let token = credential
                    .read()
                    .await
                    .map_err(|_| KeySyncError::InvalidConfig(FORGEJO_IDENTITY_DIR))?;
                let mut client = Self::new(&root, &login, &token)?;
                client.credential = credential;
                Ok(Some(client))
            }
            _ => Ok(None),
        }
    }

    /// [`Self::from_lookup`] over the process environment.
    ///
    /// # Errors
    /// As [`Self::new`].
    pub async fn from_env() -> Result<Option<Self>, KeySyncError> {
        Self::from_lookup(|name| std::env::var(name).ok()).await
    }

    async fn request(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, KeySyncError> {
        let token = self
            .credential
            .read()
            .await
            .map_err(|_| KeySyncError::InvalidConfig(FORGEJO_IDENTITY_DIR))?;
        Ok(builder
            .header(reqwest::header::AUTHORIZATION, format!("token {token}"))
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .timeout(REQUEST_TIMEOUT))
    }

    fn checked(
        response: Result<reqwest::Response, reqwest::Error>,
        action: &'static str,
    ) -> Result<reqwest::Response, KeySyncError> {
        let response = response.map_err(|source| KeySyncError::Request { action, source })?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            401 | 403 => Err(KeySyncError::Authentication),
            status => Err(KeySyncError::Api { action, status }),
        }
    }

    async fn json<T: serde::de::DeserializeOwned>(
        response: reqwest::Response,
        action: &'static str,
    ) -> Result<T, KeySyncError> {
        response
            .json::<T>()
            .await
            .map_err(|source| KeySyncError::Response { action, source })
    }

    /// Refuse unless the token answers as the configured service login.
    ///
    /// # Errors
    /// [`KeySyncError::WrongIdentity`] for any other identity, including the
    /// reserved administrator seat; transport and API errors otherwise.
    pub async fn verify_identity(&self) -> Result<(), KeySyncError> {
        let action = "reading the key-sync identity";
        let url = format!("{}/user", self.api_base);
        let response = Self::checked(self.request(self.http.get(url)).await?.send().await, action)?;
        let user: UserBody = Self::json(response, action).await?;
        if user.login != self.login || user.login.eq_ignore_ascii_case(RESERVED_ADMIN_LOGIN) {
            return Err(KeySyncError::WrongIdentity);
        }
        Ok(())
    }

    /// The login of the one Forgejo account whose email is exactly `email`
    /// (compared without case), or `None` when there is no such account yet —
    /// the Person has not signed in to Forgejo.
    ///
    /// # Errors
    /// [`KeySyncError::AmbiguousAccount`] when more than one account matches.
    pub async fn find_login_by_email(&self, email: &str) -> Result<Option<String>, KeySyncError> {
        let action = "listing Forgejo accounts";
        let wanted = email.trim();
        let mut found: Option<String> = None;
        for page in 1..=MAX_PAGES {
            let url = format!(
                "{}/admin/users?page={page}&limit={PAGE_LIMIT}",
                self.api_base
            );
            let response =
                Self::checked(self.request(self.http.get(url)).await?.send().await, action)?;
            let users: Vec<UserBody> = Self::json(response, action).await?;
            for user in &users {
                if user.email.trim().eq_ignore_ascii_case(wanted) {
                    if found.is_some() || !is_valid_login(&user.login) {
                        return Err(KeySyncError::AmbiguousAccount);
                    }
                    found = Some(user.login.clone());
                }
            }
            if users.len() < PAGE_LIMIT {
                return Ok(found);
            }
        }
        Err(KeySyncError::TooManyPages { action })
    }

    /// Every SSH key on `login`'s account.
    ///
    /// # Errors
    /// Transport, API, and paging errors.
    pub async fn list_keys(&self, login: &str) -> Result<Vec<ForgeKey>, KeySyncError> {
        let action = "listing an account's SSH keys";
        if !is_valid_login(login) {
            return Err(KeySyncError::InvalidConfig("Forgejo account login"));
        }
        let mut keys = Vec::new();
        for page in 1..=MAX_PAGES {
            let url = format!(
                "{}/users/{login}/keys?page={page}&limit={PAGE_LIMIT}",
                self.api_base
            );
            let response =
                Self::checked(self.request(self.http.get(url)).await?.send().await, action)?;
            let batch: Vec<ForgeKey> = Self::json(response, action).await?;
            let last = batch.len() < PAGE_LIMIT;
            keys.extend(batch);
            if last {
                return Ok(keys);
            }
        }
        Err(KeySyncError::TooManyPages { action })
    }

    /// Remove one key from `login`'s account by its forge id.
    ///
    /// # Errors
    /// Transport and API errors. A key already gone (404) is success.
    pub async fn delete_key(&self, login: &str, id: i64) -> Result<(), KeySyncError> {
        let action = "removing an SSH key";
        if !is_valid_login(login) {
            return Err(KeySyncError::InvalidConfig("Forgejo account login"));
        }
        let url = format!("{}/admin/users/{login}/keys/{id}", self.api_base);
        match self.request(self.http.delete(url)).await?.send().await {
            Ok(response) if response.status().as_u16() == 404 => Ok(()),
            other => Self::checked(other, action).map(|_| ()),
        }
    }

    /// Make the account whose email is `email` hold exactly `desired` among
    /// its Navigator-managed keys. `Ok(None)` when no Forgejo account carries
    /// that email yet. With `dry_run`, reads only and reports the plan.
    ///
    /// # Errors
    /// Identity, transport, and API errors. A failure part-way leaves the
    /// account between states; the next run converges it.
    pub async fn reconcile(
        &self,
        email: &str,
        desired: &[String],
        dry_run: bool,
    ) -> Result<Option<KeyReconciliation>, KeySyncError> {
        self.verify_identity().await?;
        let Some(login) = self.find_login_by_email(email).await? else {
            return Ok(None);
        };
        let current = self.list_keys(&login).await?;
        let plan = plan(desired, &current);
        if !dry_run {
            for (id, _) in &plan.remove {
                self.delete_key(&login, *id).await?;
            }
        }
        Ok(Some(KeyReconciliation {
            forgejo_login: login,
            added: Vec::new(),
            removed: plan
                .remove
                .into_iter()
                .map(|(_, fingerprint)| fingerprint)
                .collect(),
            drift: plan.drift,
            dry_run,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Synthetic ed25519 bodies: a 32-byte point of one repeated byte.
    fn ed25519(fill: u8) -> String {
        let mut blob = Vec::new();
        for part in [b"ssh-ed25519".as_slice(), &[fill; 32]] {
            blob.extend_from_slice(&u32::try_from(part.len()).unwrap().to_be_bytes());
            blob.extend_from_slice(part);
        }
        format!(
            "ssh-ed25519 {}",
            base64::engine::general_purpose::STANDARD.encode(blob)
        )
    }

    fn desired(fill: u8) -> String {
        fingerprint_of_line(&ed25519(fill)).unwrap()
    }

    fn forge_key(id: i64, fill: u8, title: &str) -> ForgeKey {
        ForgeKey {
            id,
            key: ed25519(fill),
            title: title.into(),
            fingerprint: String::new(),
        }
    }

    #[test]
    fn fingerprint_matches_the_openssh_spelling() {
        // `ssh-keygen -lf` over the all-zero synthetic ed25519 key.
        let line = ed25519(0);
        let fingerprint = fingerprint_of_line(&line).unwrap();
        assert!(fingerprint.starts_with("SHA256:"));
        assert!(
            !fingerprint.ends_with('='),
            "unpadded, as ssh-keygen prints"
        );
        assert_eq!(fingerprint.len(), "SHA256:".len() + 43);
        assert_eq!(
            fingerprint_of_line(&format!("{line} a-comment")),
            Some(fingerprint),
            "a comment does not change the fingerprint"
        );
        assert_eq!(fingerprint_of_line("ssh-ed25519 not*base64"), None);
    }

    #[test]
    fn plan_removes_stale_managed_and_reports_unmanaged() {
        let want = [desired(1), desired(2)];
        let current = [
            forge_key(10, 1, "navigator:laptop"),
            forge_key(11, 3, "navigator:old"),
            forge_key(12, 4, "added by hand"),
        ];
        let plan = plan(&want, &current);
        assert_eq!(
            plan.remove,
            vec![(11, fingerprint_of_line(&ed25519(3)).unwrap())]
        );
        assert_eq!(plan.drift, vec![fingerprint_of_line(&ed25519(4)).unwrap()]);
    }

    #[test]
    fn plan_is_a_no_op_once_converged_whatever_the_title() {
        let want = [desired(1), desired(2)];
        let current = [
            forge_key(10, 1, "navigator:laptop"),
            // A wanted key someone added by hand is present, not drift.
            forge_key(11, 2, "my desktop"),
        ];
        assert_eq!(plan(&want, &current), KeyPlan::default());
    }

    #[test]
    fn plan_never_duplicates_and_drops_a_managed_duplicate() {
        let want = [desired(1), desired(1)];
        let plan_empty = plan(&want, &[]);
        assert_eq!(plan_empty, KeyPlan::default());
        let current = [
            forge_key(10, 1, "navigator:laptop"),
            forge_key(11, 1, "navigator:laptop"),
        ];
        let plan = plan(&want, &current);
        assert_eq!(plan.remove.len(), 1);
        assert_eq!(plan.remove[0].0, 11);
    }

    #[test]
    fn nothing_desired_removes_every_managed_key_and_only_those() {
        let current = [
            forge_key(10, 1, "navigator:laptop"),
            forge_key(12, 4, "added by hand"),
        ];
        let plan = plan(&[], &current);
        assert_eq!(plan.remove.len(), 1);
        assert_eq!(plan.remove[0].0, 10);
        assert_eq!(plan.drift.len(), 1);
    }

    /// A malformed account login never reaches the forge's key endpoints.
    #[tokio::test]
    async fn key_reads_and_removals_refuse_a_malformed_login() {
        let keys =
            ForgejoUserKeys::new("https://forge.example.test", "navigator-key-sync", "t").unwrap();
        assert!(matches!(
            keys.list_keys("../admin").await,
            Err(KeySyncError::InvalidConfig("Forgejo account login"))
        ));
        assert!(matches!(
            keys.delete_key("", 10).await,
            Err(KeySyncError::InvalidConfig("Forgejo account login"))
        ));
    }

    #[tokio::test]
    async fn configuration_refuses_the_reserved_seat_plain_http_and_blank_tokens() {
        assert!(
            ForgejoUserKeys::new("https://forge.example.test", "navigator-key-sync", "t").is_ok()
        );
        assert!(
            ForgejoUserKeys::new("http://forge.example.test", "navigator-key-sync", "t").is_err()
        );
        assert!(
            ForgejoUserKeys::new("https://forge.example.test", "navigator-admin", "t").is_err()
        );
        assert!(ForgejoUserKeys::new("https://forge.example.test", "a/b", "t").is_err());
        assert!(
            ForgejoUserKeys::new("https://forge.example.test", "navigator-key-sync", " ").is_err()
        );
        let unset = ForgejoUserKeys::from_lookup(|_| None).await.unwrap();
        assert!(unset.is_none(), "an unconfigured deployment skips the sync");
        let partial = ForgejoUserKeys::from_lookup(|name| {
            (name == NAVIGATOR_FORGEJO_ROOT_URL_ENV).then(|| "https://forge.example.test".into())
        })
        .await
        .unwrap();
        assert!(partial.is_none());
    }

    #[tokio::test]
    async fn a_configured_sync_reads_its_mounted_key_revocation_grant() {
        let root = "https://forge.example.test";
        let mount = tempfile::tempdir().unwrap();
        let grant = mount.path().join("key-revocation");
        std::fs::create_dir(&grant).unwrap();
        let binding = json!({
            "origin": root, "issuer": "https://issuer.example.test",
            "subject": "test-key-sync", "audience": "key-revocation",
        });
        std::fs::write(grant.join("binding.json"), binding.to_string()).unwrap();
        let now = chrono::Utc::now().timestamp();
        let claims = json!({
            "iss": binding["issuer"], "sub": binding["subject"],
            "aud": [binding["audience"].clone()], "iat": now, "exp": now + 590,
        });
        let token = format!(
            "fixture.{}.fixture",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        std::fs::write(grant.join("token"), &token).unwrap();
        let directory = mount.path().to_str().unwrap().to_owned();
        let lookup = |name: &str| match name {
            NAVIGATOR_FORGEJO_ROOT_URL_ENV => Some(root.to_owned()),
            NAVIGATOR_FORGEJO_KEY_SYNC_LOGIN_ENV => Some("navigator-key-sync".to_owned()),
            FORGEJO_IDENTITY_DIR => Some(directory.clone()),
            _ => None,
        };
        let client = ForgejoUserKeys::from_lookup(lookup).await.unwrap().unwrap();
        assert_eq!(client.login, "navigator-key-sync");

        std::fs::remove_file(grant.join("token")).unwrap();
        assert!(matches!(
            ForgejoUserKeys::from_lookup(lookup).await,
            Err(KeySyncError::InvalidConfig(FORGEJO_IDENTITY_DIR))
        ));
    }

    #[test]
    fn debug_redacts_the_token() {
        let client = ForgejoUserKeys::new(
            "https://forge.example.test",
            "navigator-key-sync",
            "secret-token",
        )
        .unwrap();
        assert!(!format!("{client:?}").contains("secret-token"));
    }

    async fn identity(server: &MockServer, login: &str) {
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .and(header("authorization", "token synthetic-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"login": login})))
            .mount(server)
            .await;
    }

    async fn accounts(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"login": "someone-else", "email": "other@example.test"},
                {"login": "synthetic-lawyer", "email": "Synthetic.Lawyer@example.test"},
            ])))
            .mount(server)
            .await;
    }

    fn client(server: &MockServer) -> ForgejoUserKeys {
        ForgejoUserKeys::new(&server.uri(), "navigator-key-sync", "synthetic-token").unwrap()
    }

    #[tokio::test]
    async fn reconcile_only_revokes_stale_managed_keys() {
        let server = MockServer::start().await;
        identity(&server, "navigator-key-sync").await;
        accounts(&server).await;
        let stale = ed25519(3);
        let unmanaged = ed25519(4);
        Mock::given(method("GET"))
            .and(path("/api/v1/users/synthetic-lawyer/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 11, "key": stale, "title": "navigator:old"},
                {"id": 12, "key": unmanaged, "title": "by hand"},
            ])))
            .mount(&server)
            .await;
        let want = desired(1);
        Mock::given(method("POST"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/keys"))
            .respond_with(ResponseTemplate::new(403))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/keys/11"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/keys/12"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;

        let report = client(&server)
            .reconcile(
                "synthetic.lawyer@example.test",
                std::slice::from_ref(&want),
                false,
            )
            .await
            .unwrap()
            .expect("the account exists");
        assert_eq!(report.forgejo_login, "synthetic-lawyer");
        assert!(report.added.is_empty());
        assert_eq!(report.removed, vec![fingerprint_of_line(&stale).unwrap()]);
        assert_eq!(report.drift, vec![fingerprint_of_line(&unmanaged).unwrap()]);
    }

    #[tokio::test]
    async fn a_converged_account_and_a_dry_run_write_nothing() {
        let server = MockServer::start().await;
        identity(&server, "navigator-key-sync").await;
        accounts(&server).await;
        let want = desired(1);
        Mock::given(method("GET"))
            .and(path("/api/v1/users/synthetic-lawyer/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 10, "key": ed25519(1), "title": "navigator:laptop"},
                {"id": 11, "key": ed25519(3), "title": "navigator:old"},
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;
        let report = client(&server)
            .reconcile("synthetic.lawyer@example.test", &[want], true)
            .await
            .unwrap()
            .unwrap();
        assert!(report.dry_run);
        assert!(report.added.is_empty());
        assert_eq!(
            report.removed.len(),
            1,
            "the dry run reports the removal it would make"
        );
    }

    #[tokio::test]
    async fn a_token_answering_as_another_identity_is_refused_before_any_write() {
        let server = MockServer::start().await;
        identity(&server, "navigator-admin").await;
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(0)
            .mount(&server)
            .await;
        let error = client(&server)
            .reconcile("synthetic.lawyer@example.test", &[desired(1)], false)
            .await
            .unwrap_err();
        assert!(matches!(error, KeySyncError::WrongIdentity));
    }

    #[tokio::test]
    async fn a_failing_forge_is_named_and_a_shared_email_matches_no_single_account() {
        let failing = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&failing)
            .await;
        assert!(matches!(
            client(&failing).verify_identity().await,
            Err(KeySyncError::Api { action, status: 500 })
                if action == "reading the key-sync identity"
        ));

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"login": "first-account", "email": "shared@example.test"},
                {"login": "second-account", "email": "Shared@example.test"},
            ])))
            .mount(&server)
            .await;
        assert!(matches!(
            client(&server)
                .find_login_by_email("shared@example.test")
                .await,
            Err(KeySyncError::AmbiguousAccount)
        ));
    }

    #[tokio::test]
    async fn no_forgejo_account_yet_is_reported_not_an_error() {
        let server = MockServer::start().await;
        identity(&server, "navigator-key-sync").await;
        accounts(&server).await;
        let outcome = client(&server)
            .reconcile("nobody@example.test", &[desired(1)], false)
            .await
            .unwrap();
        assert!(outcome.is_none());
    }

    #[tokio::test]
    async fn account_lookup_pages_until_a_short_page() {
        let server = MockServer::start().await;
        let full: Vec<_> = (0..PAGE_LIMIT)
            .map(|n| json!({"login": format!("user-{n}"), "email": format!("user-{n}@example.test")}))
            .collect();
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(full)))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"login": "late-user", "email": "late@example.test"}
            ])))
            .mount(&server)
            .await;
        let login = client(&server)
            .find_login_by_email("late@example.test")
            .await
            .unwrap();
        assert_eq!(login.as_deref(), Some("late-user"));
    }

    #[tokio::test]
    async fn a_rejected_credential_is_an_authentication_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        let error = client(&server).verify_identity().await.unwrap_err();
        assert!(matches!(error, KeySyncError::Authentication));
    }

    #[tokio::test]
    async fn endless_or_unreadable_listings_are_errors_and_never_a_partial_answer() {
        let server = MockServer::start().await;
        let account = json!({"login": "someone-else", "email": "other@example.test"});
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .respond_with(ResponseTemplate::new(200).set_body_json(vec![account; PAGE_LIMIT]))
            .expect(MAX_PAGES as u64)
            .mount(&server)
            .await;
        let key = json!({"id": 1, "key": "unreadable", "fingerprint": "SHA256:reported"});
        Mock::given(method("GET"))
            .and(path("/api/v1/users/sample-lawyer/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(vec![key; PAGE_LIMIT]))
            .expect(MAX_PAGES as u64)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>proxy</html>"))
            .mount(&server)
            .await;
        let keys = client(&server);
        assert!(matches!(
            keys.find_login_by_email("sample@example.test").await,
            Err(KeySyncError::TooManyPages { .. })
        ));
        assert!(matches!(
            keys.list_keys("sample-lawyer").await,
            Err(KeySyncError::TooManyPages { .. })
        ));
        assert!(matches!(
            keys.verify_identity().await,
            Err(KeySyncError::Response { .. })
        ));
        let absent = ForgejoUserKeys::new(
            crate::test_http::DEAD_ORIGIN,
            "navigator-key-sync",
            "synthetic-token",
        )
        .unwrap();
        assert!(matches!(
            absent.verify_identity().await,
            Err(KeySyncError::Request { .. })
        ));
    }

    #[test]
    fn an_unreadable_key_body_reports_the_forges_own_fingerprint() {
        let key: ForgeKey = serde_json::from_value(
            json!({"id": 1, "key": "unreadable", "fingerprint": "SHA256:reported"}),
        )
        .unwrap();
        assert_eq!(key.computed_fingerprint(), "SHA256:reported");
    }
}
