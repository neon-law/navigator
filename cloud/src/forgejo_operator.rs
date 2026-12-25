//! Mint a short-lived Forgejo Git credential for a person's own account.
//!
//! The operator exchange (`navigator forgejo login`) signs in to Navigator
//! once and asks the deployment's `/app/api/forgejo/git-credential` door for
//! each Forgejo host the work needs. The door runs this client: it finds the
//! person's Forgejo account by exact email, replaces the one managed
//! `navigator:git` access token on that account, and returns the fresh value,
//! which the deployment never stores.
//!
//! The minting identity is a dedicated workload identity — the projection
//! under [`OPERATOR_DUTY`] with user-token administration — never the
//! reserved administrator seat, and never a person's own login.

use std::time::Duration;

use serde::Deserialize;

use crate::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;
use crate::forgejo_organization::{api_base, ForgejoCredential, FORGEJO_IDENTITY_DIR};

/// The Forgejo login of the dedicated operator-minting service identity.
pub const NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV: &str = "NAVIGATOR_FORGEJO_OPERATOR_LOGIN";
/// The root of the renderer-managed operator projection, when provided.
pub const NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR_ENV: &str =
    "NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR";
/// The projection duty whose rotating token answers as the minting identity.
pub const OPERATOR_DUTY: &str = "operator-git";
/// The title of the one access token the exchange manages on a person's
/// account. Minting replaces it, so an account never holds two.
pub const MANAGED_TOKEN_TITLE: &str = "navigator:git";
/// The scopes the minted Git credential carries: repository read and write,
/// nothing administrative.
pub const GIT_TOKEN_SCOPES: &[&str] = &["read:repository", "write:repository"];

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = concat!("neon-law-navigator/", env!("CARGO_PKG_VERSION"));
const PAGE_LIMIT: usize = 50;
/// A bound on every paged read, so a misbehaving forge cannot hold a mint open.
const MAX_PAGES: usize = 200;

/// Why a Git credential could not be minted.
#[derive(Debug, thiserror::Error)]
pub enum OperatorMintError {
    #[error("Forgejo operator minting is misconfigured: {0}")]
    InvalidConfig(&'static str),
    #[error("the operator-minting token answers as a different Forgejo identity")]
    WrongIdentity,
    #[error("Forgejo rejected the operator-minting credential")]
    Authentication,
    #[error("no Forgejo account carries this email; sign in to Forgejo once")]
    NoAccount,
    #[error("more than one Forgejo account carries this email address")]
    AmbiguousAccount,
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
    #[error("Forgejo paged past the read bound while {action}")]
    TooManyPages { action: &'static str },
}

#[derive(Deserialize)]
struct UserBody {
    #[serde(default)]
    login: String,
    #[serde(default)]
    email: String,
}

#[derive(Deserialize)]
struct TokenBody {
    id: i64,
    #[serde(default)]
    name: String,
    /// Forgejo returns the created token's secret in this field, once, at
    /// creation. Listing only names and ids.
    #[serde(default)]
    sha1: String,
}

/// The operator-minting service identity's client on one Forgejo installation.
#[derive(Clone)]
pub struct ForgejoOperator {
    api_base: String,
    login: String,
    credential: ForgejoCredential,
    http: reqwest::Client,
}

impl std::fmt::Debug for ForgejoOperator {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ForgejoOperator")
            .field("api_base", &self.api_base)
            .field("login", &self.login)
            .field("token", &"[redacted]")
            .finish_non_exhaustive()
    }
}

fn is_valid_login(login: &str) -> bool {
    !login.is_empty()
        && login.len() <= 40
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl ForgejoOperator {
    /// A client for the minting identity `login` on the Forgejo at `root_url`.
    ///
    /// # Errors
    /// [`OperatorMintError::InvalidConfig`] when the root URL is not `https`
    /// (or `http` on a loopback test host), the login is malformed, or the
    /// token is blank.
    pub fn new(root_url: &str, login: &str, token: &str) -> Result<Self, OperatorMintError> {
        let login = login.trim();
        if !is_valid_login(login) {
            return Err(OperatorMintError::InvalidConfig(
                NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV,
            ));
        }
        if login.eq_ignore_ascii_case(crate::forgejo_user_keys::RESERVED_ADMIN_LOGIN) {
            return Err(OperatorMintError::InvalidConfig(
                "the reserved navigator-admin seat cannot mint operator credentials",
            ));
        }
        if token.trim().is_empty() {
            return Err(OperatorMintError::InvalidConfig(FORGEJO_IDENTITY_DIR));
        }
        Ok(Self {
            api_base: api_base(root_url)
                .map_err(|_| OperatorMintError::InvalidConfig(NAVIGATOR_FORGEJO_ROOT_URL_ENV))?,
            login: login.to_string(),
            credential: ForgejoCredential::Supplied(token.trim().to_string()),
            http: reqwest::Client::new(),
        })
    }

    /// Build the client from `get`. `Ok(None)` when the deployment has not
    /// configured operator minting at all (any setting unset or blank); a
    /// configured but invalid value is an error.
    ///
    /// # Errors
    /// As [`Self::new`].
    pub async fn from_lookup(
        get: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, OperatorMintError> {
        let value = |name: &str| get(name).filter(|value| !value.trim().is_empty());
        match (
            value(NAVIGATOR_FORGEJO_ROOT_URL_ENV),
            value(NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV),
            value(NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR_ENV)
                .or_else(|| value(FORGEJO_IDENTITY_DIR)),
        ) {
            (Some(root), Some(login), Some(dir)) => {
                let credential = ForgejoCredential::Projected {
                    directory: std::path::Path::new(&dir).join(OPERATOR_DUTY),
                    origin: root.clone(),
                };
                let token = credential
                    .read()
                    .await
                    .map_err(|_| OperatorMintError::InvalidConfig(FORGEJO_IDENTITY_DIR))?;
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
    pub async fn from_env() -> Result<Option<Self>, OperatorMintError> {
        Self::from_lookup(|name| std::env::var(name).ok()).await
    }

    async fn request(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, OperatorMintError> {
        let token = self
            .credential
            .read()
            .await
            .map_err(|_| OperatorMintError::InvalidConfig(FORGEJO_IDENTITY_DIR))?;
        Ok(builder
            .bearer_auth(token)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .timeout(REQUEST_TIMEOUT))
    }

    fn checked(
        response: Result<reqwest::Response, reqwest::Error>,
        action: &'static str,
    ) -> Result<reqwest::Response, OperatorMintError> {
        let response = response.map_err(|source| OperatorMintError::Request { action, source })?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            401 | 403 => Err(OperatorMintError::Authentication),
            status => Err(OperatorMintError::Api { action, status }),
        }
    }

    async fn json<T: serde::de::DeserializeOwned>(
        response: reqwest::Response,
        action: &'static str,
    ) -> Result<T, OperatorMintError> {
        response
            .json::<T>()
            .await
            .map_err(|source| OperatorMintError::Response { action, source })
    }

    /// Refuse unless the token answers as the configured service login.
    ///
    /// # Errors
    /// [`OperatorMintError::WrongIdentity`] for any other identity;
    /// transport and API errors otherwise.
    pub async fn verify_identity(&self) -> Result<(), OperatorMintError> {
        let action = "reading the operator-minting identity";
        let url = format!("{}/user", self.api_base);
        let response = Self::checked(self.request(self.http.get(url)).await?.send().await, action)?;
        let user: UserBody = Self::json(response, action).await?;
        if user.login != self.login {
            return Err(OperatorMintError::WrongIdentity);
        }
        Ok(())
    }

    /// The login of the one Forgejo account whose email is exactly `email`
    /// (compared without case), or [`OperatorMintError::NoAccount`] when the
    /// person has not signed in to Forgejo yet.
    ///
    /// # Errors
    /// [`OperatorMintError::AmbiguousAccount`] when more than one account
    /// matches; transport, API, and paging errors otherwise.
    pub async fn find_login_by_email(&self, email: &str) -> Result<String, OperatorMintError> {
        let wanted = email.trim();
        let mut found: Option<String> = None;
        for (login, account_email) in self.accounts().await? {
            if account_email.trim().eq_ignore_ascii_case(wanted) {
                if found.is_some() || !is_valid_login(&login) {
                    return Err(OperatorMintError::AmbiguousAccount);
                }
                found = Some(login);
            }
        }
        found.ok_or(OperatorMintError::NoAccount)
    }

    /// Every Forgejo account as `(login, email)`, read through site
    /// administration so each email is the account's own.
    ///
    /// # Errors
    /// Transport, API, and paging errors.
    pub async fn accounts(&self) -> Result<Vec<(String, String)>, OperatorMintError> {
        let action = "listing Forgejo accounts";
        let mut accounts = Vec::new();
        for page in 1..=MAX_PAGES {
            let url = format!(
                "{}/admin/users?page={page}&limit={PAGE_LIMIT}",
                self.api_base
            );
            let response =
                Self::checked(self.request(self.http.get(url)).await?.send().await, action)?;
            let users: Vec<UserBody> = Self::json(response, action).await?;
            let last = users.len() < PAGE_LIMIT;
            accounts.extend(users.into_iter().map(|user| (user.login, user.email)));
            if last {
                return Ok(accounts);
            }
        }
        Err(OperatorMintError::TooManyPages { action })
    }

    /// Replace the account's managed `navigator:git` token with a fresh one
    /// and return `(login, token)`. An account holds at most one managed
    /// token: every mint deletes the previous one first.
    ///
    /// # Errors
    /// [`OperatorMintError::NoAccount`] when no account carries `email`;
    /// transport, API, and paging errors otherwise.
    pub async fn mint_git_credential(
        &self,
        email: &str,
    ) -> Result<(String, String), OperatorMintError> {
        let login = self.find_login_by_email(email).await?;
        let replaced = self.delete_managed_token(&login).await?;
        let action = "creating the managed Git token";
        let url = format!("{}/admin/users/{login}/tokens", self.api_base);
        let body = serde_json::json!({
            "name": MANAGED_TOKEN_TITLE,
            "scopes": GIT_TOKEN_SCOPES,
        });
        let response = Self::checked(
            self.request(self.http.post(url))
                .await?
                .json(&body)
                .send()
                .await,
            action,
        )?;
        let token: TokenBody = Self::json(response, action).await?;
        if replaced {
            tracing::info!(
                forgejo_login = %login,
                "replaced the previous managed operator Git token"
            );
        }
        Ok((login, token.sha1))
    }

    /// Delete the account's managed token. Returns whether one existed.
    async fn delete_managed_token(&self, login: &str) -> Result<bool, OperatorMintError> {
        let action = "listing an account's access tokens";
        for page in 1..=MAX_PAGES {
            let url = format!(
                "{}/admin/users/{login}/tokens?page={page}&limit={PAGE_LIMIT}",
                self.api_base
            );
            let response =
                Self::checked(self.request(self.http.get(url)).await?.send().await, action)?;
            let tokens: Vec<TokenBody> = Self::json(response, action).await?;
            for token in &tokens {
                if token.name == MANAGED_TOKEN_TITLE {
                    let action = "deleting the previous managed Git token";
                    let url = format!("{}/admin/users/{login}/tokens/{}", self.api_base, token.id);
                    Self::checked(
                        self.request(self.http.delete(url)).await?.send().await,
                        action,
                    )?;
                    return Ok(true);
                }
            }
            if tokens.len() < PAGE_LIMIT {
                return Ok(false);
            }
        }
        Err(OperatorMintError::TooManyPages {
            action: "listing an account's access tokens",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn identity(server: &MockServer, login: &str) {
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"login": login, "email": "mint@example.test"})),
            )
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

    fn client(server: &MockServer) -> ForgejoOperator {
        ForgejoOperator::new(&server.uri(), "navigator-operator", "synthetic-token").unwrap()
    }

    #[tokio::test]
    async fn dedicated_operator_projection_takes_precedence_over_the_legacy_directory() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

        let root = tempfile::tempdir().unwrap();
        let projection = root.path().join(OPERATOR_DUTY);
        std::fs::create_dir(&projection).unwrap();
        let forge = "https://forge.example.test";
        let issuer = "https://issuer.example.test";
        std::fs::write(
            projection.join("binding.json"),
            json!({"origin": forge, "issuer": issuer, "subject": "test-web", "audience": "test-operator"}).to_string(),
        ).unwrap();
        let now = chrono::Utc::now().timestamp();
        let claims = json!({"iat": now, "exp": now + 590, "iss": issuer, "sub": "test-web", "aud": ["test-operator"]});
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        std::fs::write(
            projection.join("token"),
            format!("fixture.{payload}.fixture"),
        )
        .unwrap();
        let current = root.path().display().to_string();
        let legacy = root.path().join("unavailable-legacy").display().to_string();
        // The operator's own directory wins over the shared one, which serves only without it.
        for directories in [
            vec![
                (
                    NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR_ENV,
                    current.as_str(),
                ),
                (FORGEJO_IDENTITY_DIR, legacy.as_str()),
            ],
            vec![(FORGEJO_IDENTITY_DIR, current.as_str())],
        ] {
            let mut run = directories;
            run.push((NAVIGATOR_FORGEJO_ROOT_URL_ENV, forge));
            run.push((NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV, "navigator-operator"));
            let operator = ForgejoOperator::from_lookup(crate::test_http::lookup(&run)).await;
            assert!(operator.unwrap().is_some());
        }
    }

    #[tokio::test]
    async fn minting_replaces_the_previous_managed_token_and_returns_the_fresh_value() {
        let server = MockServer::start().await;
        identity(&server, "navigator-operator").await;
        accounts(&server).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/tokens"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 7, "name": "navigator:git"},
                {"id": 9, "name": "by hand"},
            ])))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/tokens/7"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/tokens/9"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/tokens"))
            .and(header("authorization", "Bearer synthetic-token"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 11, "name": MANAGED_TOKEN_TITLE, "sha1": "fresh-minted-token",
            })))
            .expect(1)
            .mount(&server)
            .await;

        let (login, token) = client(&server)
            .mint_git_credential("synthetic.lawyer@example.test")
            .await
            .unwrap();
        assert_eq!(login, "synthetic-lawyer");
        assert_eq!(token, "fresh-minted-token");
    }

    #[tokio::test]
    async fn a_person_without_a_forgejo_account_is_refused_before_any_write() {
        let server = MockServer::start().await;
        identity(&server, "navigator-operator").await;
        accounts(&server).await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201))
            .expect(0)
            .mount(&server)
            .await;
        let error = client(&server)
            .mint_git_credential("nobody@example.test")
            .await
            .unwrap_err();
        assert!(matches!(error, OperatorMintError::NoAccount));
    }

    #[tokio::test]
    async fn a_token_answering_as_another_identity_is_refused() {
        let server = MockServer::start().await;
        identity(&server, "navigator-admin").await;
        let error = client(&server).verify_identity().await.unwrap_err();
        assert!(matches!(error, OperatorMintError::WrongIdentity));
    }

    #[tokio::test]
    async fn two_accounts_sharing_an_email_refuse_the_mint() {
        let server = MockServer::start().await;
        identity(&server, "navigator-operator").await;
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"login": "synthetic-lawyer", "email": "shared@example.test"},
                {"login": "other-lawyer", "email": "shared@example.test"},
            ])))
            .mount(&server)
            .await;
        let error = client(&server)
            .mint_git_credential("shared@example.test")
            .await
            .unwrap_err();
        assert!(matches!(error, OperatorMintError::AmbiguousAccount));
    }

    #[test]
    fn the_reserved_administrator_login_is_never_the_minting_identity() {
        let error = ForgejoOperator::new(
            "https://forge.example.test",
            "navigator-admin",
            "synthetic-token",
        );
        assert!(error.is_err(), "the reserved seat cannot mint credentials");
    }

    #[tokio::test]
    async fn a_matching_identity_verifies_and_a_refused_token_write_names_its_step() {
        let server = MockServer::start().await;
        identity(&server, "navigator-operator").await;
        accounts(&server).await;
        client(&server).verify_identity().await.unwrap();
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/tokens"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!([{"id": 7, "name": MANAGED_TOKEN_TITLE}])),
            )
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/tokens"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        for verb in ["DELETE", "POST"] {
            Mock::given(method(verb))
                .respond_with(ResponseTemplate::new(500))
                .mount(&server)
                .await;
        }
        let operator = client(&server);
        assert!(matches!(
            operator.mint_git_credential("synthetic.lawyer@example.test").await,
            Err(OperatorMintError::Api { action, status: 500 })
                if action == "deleting the previous managed Git token"
        ));
        assert!(matches!(
            operator.mint_git_credential("synthetic.lawyer@example.test").await,
            Err(OperatorMintError::Api { action, status: 500 })
                if action == "creating the managed Git token"
        ));
    }

    #[tokio::test]
    async fn a_first_mint_deletes_nothing_and_refusals_are_classified_without_the_token() {
        let server = MockServer::start().await;
        identity(&server, "navigator-operator").await;
        accounts(&server).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/tokens"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!([{"id": 9, "name": "by hand"}])),
            )
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/tokens"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 12, "name": MANAGED_TOKEN_TITLE, "sha1": "first-minted-token",
            })))
            .mount(&server)
            .await;
        let operator = client(&server);
        assert_eq!(
            operator
                .mint_git_credential("synthetic.lawyer@example.test")
                .await
                .unwrap(),
            (
                "synthetic-lawyer".to_owned(),
                "first-minted-token".to_owned()
            )
        );
        let shown = format!("{operator:?}");
        assert!(shown.contains("navigator-operator") && shown.contains("[redacted]"));
        assert!(!shown.contains("synthetic-token"), "{shown}");

        for (status, expected) in [(401, "auth"), (403, "auth"), (502, "api")] {
            let refusing = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(status))
                .mount(&refusing)
                .await;
            let error = client(&refusing).verify_identity().await.unwrap_err();
            assert!(matches!(
                (expected, error),
                ("auth", OperatorMintError::Authentication)
                    | ("api", OperatorMintError::Api { status: 502, .. })
            ));
        }

        for (login, token) in [("", "t"), ("has space", "t"), ("navigator-operator", "  ")] {
            assert!(matches!(
                ForgejoOperator::new("https://forge.example.test", login, token),
                Err(OperatorMintError::InvalidConfig(_))
            ));
        }
        assert!(ForgejoOperator::from_lookup(|_| None)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn endless_listings_and_unreadable_answers_mint_nothing() {
        let server = MockServer::start().await;
        let account = json!({"login": "someone-else", "email": "other@example.test"});
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .respond_with(ResponseTemplate::new(200).set_body_json(vec![account; PAGE_LIMIT]))
            .up_to_n_times(MAX_PAGES as u64)
            .expect(MAX_PAGES as u64)
            .mount(&server)
            .await;
        accounts(&server).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users/synthetic-lawyer/tokens"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(vec![json!({"id": 9, "name": "by hand"}); PAGE_LIMIT]),
            )
            .expect(MAX_PAGES as u64)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>proxy</html>"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let operator = client(&server);
        for action in [
            "listing Forgejo accounts",
            "listing an account's access tokens",
        ] {
            assert!(matches!(
                operator
                    .mint_git_credential("synthetic.lawyer@example.test")
                    .await,
                Err(OperatorMintError::TooManyPages { action: found }) if found == action
            ));
        }
        assert!(matches!(
            operator.verify_identity().await,
            Err(OperatorMintError::Response { .. })
        ));
    }
}
