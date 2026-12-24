//! Delegated Microsoft authorization for one verified Firm mailbox.

use std::io::IsTerminal as _;
use std::time::Duration;

use anyhow::{anyhow, ensure, Context, Result};
use model::mail_provider::MailProvider;
use serde::Deserialize;
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

use super::{login, provider_settings::SiteMail, Keychain, SecretStore};

const TOKEN_SERVICE: &str = "com.neonlaw.navigator.outlook.refresh-token";
const SCOPES: &str = "Mail.ReadWrite offline_access User.Read";
const IDENTITY_API: &str = "https://login.microsoftonline.com";
pub(super) const GRAPH_API: &str = "https://graph.microsoft.com/v1.0";

/// Where a mailbox signs in and keeps its refresh credential.
struct Doors<'a> {
    store: &'a dyn SecretStore,
    identity: &'a str,
    graph: &'a str,
}

const PRODUCTION: Doors<'static> = Doors {
    store: &Keychain,
    identity: IDENTITY_API,
    graph: GRAPH_API,
};

pub(super) struct Binding {
    pub firm_id: Uuid,
    pub tenant_id: Uuid,
    client_id: Uuid,
    pub mailbox: String,
}

impl Binding {
    pub fn from_site(site: Option<&SiteMail>) -> Result<Option<Self>> {
        let Some(SiteMail {
            firm_id,
            mail:
                MailProvider::Outlook {
                    tenant_id,
                    client_id,
                },
            mailbox,
        }) = site
        else {
            return Ok(None);
        };
        let mailbox = mailbox
            .as_deref()
            .map(str::trim)
            .filter(|mailbox| mailbox.contains('@') && !mailbox.chars().any(char::is_whitespace))
            .context("Outlook requires an enrolled mailbox on the signed-in Navigator Person")?;
        ensure!(
            !tenant_id.is_nil() && !client_id.is_nil(),
            "invalid Outlook tenant or public client"
        );
        Ok(Some(Self {
            firm_id: *firm_id,
            tenant_id: *tenant_id,
            client_id: *client_id,
            mailbox: mailbox.to_ascii_lowercase(),
        }))
    }

    fn storage_key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.firm_id, self.tenant_id, self.client_id, self.mailbox
        )
    }

    fn identity_endpoint(&self, identity: &str, action: &str) -> String {
        format!("{identity}/{}/oauth2/v2.0/{action}", self.tenant_id)
    }

    pub fn setup(&self) -> Result<()> {
        self.setup_in(&Keychain)
    }

    fn setup_in(&self, store: &dyn SecretStore) -> Result<()> {
        let stored = saved_credential(store, &self.storage_key())?.is_some();
        println!(
            "Outlook draft-only setup for navigator mail\n  Tenant: {}\n  Public client: {}\n  Refresh credential: {}",
            self.tenant_id,
            self.client_id,
            if stored { "stored" } else { "missing (run navigator mail login)" }
        );
        Ok(())
    }

    pub async fn access(&self, client: &reqwest::Client) -> Result<String> {
        self.access_through(&PRODUCTION, client).await
    }

    async fn access_through(&self, doors: &Doors<'_>, client: &reqwest::Client) -> Result<String> {
        let account = self.storage_key();
        let refresh = saved_credential(doors.store, &account)?
            .context("Outlook authorization is missing; run navigator mail login")?;
        let grant = self
            .refresh(
                client,
                &self.identity_endpoint(doors.identity, "token"),
                doors.graph,
                &refresh,
            )
            .await?;
        if let Some(rotated) = grant.refresh_token {
            doors.store.write(TOKEN_SERVICE, &account, &rotated)?;
        }
        Ok(grant.access_token)
    }

    /// Redeem an authorization code for a refresh credential on the bound mailbox.
    async fn redeem(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        graph: &str,
        exchange: &[(&str, &str)],
    ) -> Result<String> {
        let id = self.client_id.to_string();
        let mut parameters = vec![("grant_type", "authorization_code"), ("client_id", &id)];
        parameters.extend_from_slice(exchange);
        parameters.push(("scope", SCOPES));
        let grant = token(client, endpoint, &parameters).await?;
        verify_mailbox(client, graph, &grant.access_token, &self.mailbox).await?;
        grant
            .refresh_token
            .context("Microsoft did not issue a refresh credential")
    }

    /// Redeem a stored refresh credential and verify the mailbox it opens.
    async fn refresh(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        graph: &str,
        refresh: &str,
    ) -> Result<OAuthGrant> {
        let id = self.client_id.to_string();
        let grant = token(
            client,
            endpoint,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &id),
                ("refresh_token", refresh),
                ("scope", SCOPES),
            ],
        )
        .await?;
        verify_mailbox(client, graph, &grant.access_token, &self.mailbox).await?;
        Ok(grant)
    }

    pub async fn login(&self) -> Result<()> {
        ensure!(
            std::io::stdin().is_terminal(),
            "Outlook login requires an interactive terminal"
        );
        self.sign_in(&PRODUCTION, &crate::host::open_browser).await
    }

    /// The browser round trip, up to a refresh credential verified for the
    /// bound mailbox. `open` reports whether the browser opened.
    async fn sign_in(&self, doors: &Doors<'_>, open: &(dyn Fn(&str) -> bool + Sync)) -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("open the Outlook loopback listener")?;
        let redirect = format!("http://localhost:{}", listener.local_addr()?.port());
        let verifier = login::pkce_verifier();
        let state = login::random_state();
        let id = self.client_id.to_string();
        let authorization = Url::parse_with_params(
            &self.identity_endpoint(doors.identity, "authorize"),
            &[
                ("client_id", id.as_str()),
                ("redirect_uri", &redirect),
                ("response_type", "code"),
                ("response_mode", "query"),
                ("code_challenge_method", "S256"),
                ("code_challenge", &login::pkce_challenge(&verifier)),
                ("state", &state),
                ("scope", SCOPES),
                ("login_hint", &self.mailbox),
            ],
        )?;
        ensure!(
            open(authorization.as_str()),
            "could not open the Outlook authorization page"
        );
        let code = login::wait_for_provider_code(&listener, &state, "Outlook").await?;
        let refresh_token = self
            .redeem(
                &http_client()?,
                &self.identity_endpoint(doors.identity, "token"),
                doors.graph,
                &[
                    ("code", &code),
                    ("redirect_uri", &redirect),
                    ("code_verifier", &verifier),
                ],
            )
            .await?;
        doors
            .store
            .write(TOKEN_SERVICE, &self.storage_key(), &refresh_token)?;
        println!("Outlook draft-only authorization stored for the verified Navigator mailbox.");
        Ok(())
    }
}

fn saved_credential(store: &dyn SecretStore, key: &str) -> Result<Option<String>> {
    #[cfg(target_os = "macos")]
    let _interaction_disabled = (!std::io::stdin().is_terminal())
        .then(security_framework::os::macos::keychain::SecKeychain::disable_user_interaction)
        .transpose()
        .context("Outlook Keychain access unavailable; run navigator mail login interactively")?;
    store.read(TOKEN_SERVICE, key)
}

pub(super) fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?)
}

#[derive(Deserialize)]
struct OAuthGrant {
    access_token: String,
    refresh_token: Option<String>,
    scope: String,
    token_type: String,
}

async fn token(
    client: &reqwest::Client,
    endpoint: &str,
    parameters: &[(&str, &str)],
) -> Result<OAuthGrant> {
    let response = client
        .post(endpoint)
        .form(parameters)
        .send()
        .await
        .map_err(|_| anyhow!("could not reach the Microsoft token endpoint"))?;
    ensure!(
        response.status().is_success(),
        "Microsoft refused the Outlook token request ({})",
        response.status()
    );
    let grant: OAuthGrant = response
        .json()
        .await
        .map_err(|_| anyhow!("invalid Microsoft token response"))?;
    ensure!(
        grant.token_type.eq_ignore_ascii_case("bearer")
            && !grant.access_token.trim().is_empty()
            && grant
                .refresh_token
                .as_ref()
                .is_none_or(|credential| !credential.trim().is_empty()),
        "invalid Microsoft bearer credential"
    );
    check_scope(&grant.scope)?;
    Ok(grant)
}

fn check_scope(granted: &str) -> Result<()> {
    let mut scopes = std::collections::HashSet::new();
    for part in granted.split_ascii_whitespace() {
        let part = part.to_ascii_lowercase();
        ensure!(
            matches!(
                part.as_str(),
                "mail.readwrite" | "user.read" | "offline_access"
            ) && scopes.insert(part),
            "Microsoft returned scopes outside the Outlook draft-only grant"
        );
    }
    // Microsoft may omit offline_access when reporting access token scopes.
    ensure!(
        scopes.contains("mail.readwrite") && scopes.contains("user.read"),
        "Microsoft omitted a required Outlook scope"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    mail: Option<String>,
    user_principal_name: Option<String>,
}

async fn verify_mailbox(
    client: &reqwest::Client,
    graph: &str,
    access: &str,
    expected: &str,
) -> Result<()> {
    let response = client
        .get(format!("{graph}/me"))
        .query(&[("$select", "mail,userPrincipalName")])
        .bearer_auth(access)
        .send()
        .await
        .map_err(|_| anyhow!("could not verify the Outlook mailbox"))?;
    ensure!(
        response.status().is_success(),
        "Microsoft refused the mailbox identity check ({})",
        response.status()
    );
    let profile: Profile = response
        .json()
        .await
        .map_err(|_| anyhow!("invalid Microsoft mailbox identity response"))?;
    let primary = profile
        .mail
        .filter(|mailbox| !mailbox.is_empty())
        .or(profile.user_principal_name);
    ensure!(
        primary.is_some_and(|mailbox| mailbox.eq_ignore_ascii_case(expected)),
        "Outlook account differs from the verified Navigator mailbox"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::MemoryStore;
    use super::*;
    use wiremock::{
        matchers::{body_string_contains, header, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[tokio::test]
    async fn exchange_checks_pkce_and_rejects_extra_scopes_or_other_mailbox() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("code_verifier=synthetic-verifier"))
            .and(body_string_contains("grant_type=authorization_code"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "scope":"Mail.ReadWrite User.Read Mail.Send", "token_type":"Bearer",
                "access_token":"fake-access", "refresh_token":"fake-refresh"
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .and(header("authorization", "Bearer fake-access"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "mail":"another@example.test", "userPrincipalName":"expected@example.test"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let client = http_client().unwrap();
        let result = token(
            &client,
            &format!("{}/token", server.uri()),
            &[
                ("grant_type", "authorization_code"),
                ("code_verifier", "synthetic-verifier"),
            ],
        )
        .await;
        assert!(result.err().unwrap().to_string().contains("outside"));
        assert!(verify_mailbox(
            &client,
            &format!("{}/v1.0", server.uri()),
            "fake-access",
            "expected@example.test"
        )
        .await
        .is_err());
        assert!(check_scope("Mail.ReadWrite").is_err());
        assert!(check_scope("user.read Mail.ReadWrite").is_ok());
        assert!(check_scope("Mail.ReadWrite offline_access User.Read").is_ok());
    }

    async fn token_reply(reply: ResponseTemplate) -> Result<OAuthGrant> {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .respond_with(reply)
            .mount(&server)
            .await;
        token(
            &http_client().unwrap(),
            &format!("{}/token", server.uri()),
            &[("grant_type", "refresh_token")],
        )
        .await
    }

    fn grant(token_type: &str, refresh: Option<&str>) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "scope":"Mail.ReadWrite User.Read", "token_type":token_type,
            "access_token":"fake-access", "refresh_token":refresh
        }))
    }

    #[tokio::test]
    async fn a_bearer_grant_within_the_draft_only_scopes_is_accepted() {
        let granted = token_reply(grant("bearer", Some("fake-refresh")))
            .await
            .unwrap();
        assert_eq!(granted.access_token, "fake-access");
        assert_eq!(granted.refresh_token.as_deref(), Some("fake-refresh"));
        assert!(token_reply(grant("Bearer", None))
            .await
            .unwrap()
            .refresh_token
            .is_none());
    }

    #[tokio::test]
    async fn refused_malformed_or_non_bearer_grants_are_errors() {
        for (reply, expected) in [
            (
                ResponseTemplate::new(400),
                "refused the Outlook token request",
            ),
            (
                ResponseTemplate::new(200).set_body_string("not json"),
                "invalid Microsoft token response",
            ),
            (grant("mac", None), "invalid Microsoft bearer credential"),
            (
                grant("bearer", Some("  ")),
                "invalid Microsoft bearer credential",
            ),
        ] {
            let error = token_reply(reply).await.err().unwrap().to_string();
            assert!(error.contains(expected), "{error}");
        }
        let unreachable = token(&http_client().unwrap(), "http://127.0.0.1:1/token", &[])
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(unreachable.contains("could not reach"), "{unreachable}");
        assert!(check_scope("Mail.ReadWrite Mail.ReadWrite User.Read").is_err());
    }

    async fn mailbox_reply(reply: ResponseTemplate) -> Result<()> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .respond_with(reply)
            .mount(&server)
            .await;
        verify_mailbox(
            &http_client().unwrap(),
            &format!("{}/v1.0", server.uri()),
            "fake-access",
            "expected@example.test",
        )
        .await
    }

    #[tokio::test]
    async fn the_mailbox_check_falls_back_to_the_principal_name_and_refuses_failures() {
        mailbox_reply(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "mail":"", "userPrincipalName":"Expected@Example.test"
        })))
        .await
        .unwrap();
        mailbox_reply(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"mail":"EXPECTED@example.test"})),
        )
        .await
        .unwrap();
        for (reply, expected) in [
            (
                ResponseTemplate::new(401),
                "refused the mailbox identity check",
            ),
            (
                ResponseTemplate::new(200).set_body_string("[]"),
                "invalid Microsoft mailbox identity response",
            ),
            (
                ResponseTemplate::new(200).set_body_json(serde_json::json!({})),
                "differs from the verified Navigator mailbox",
            ),
        ] {
            let error = mailbox_reply(reply).await.unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
        let unreachable = verify_mailbox(
            &http_client().unwrap(),
            "http://127.0.0.1:1",
            "fake-access",
            "expected@example.test",
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(unreachable.contains("could not verify"), "{unreachable}");
    }

    #[test]
    fn only_an_outlook_site_with_real_identifiers_and_one_mailbox_binds() {
        assert!(Binding::from_site(None).unwrap().is_none());
        let gmail = SiteMail {
            firm_id: Uuid::from_u128(1),
            mail: MailProvider::Gmail,
            mailbox: Some("owner@example.test".into()),
        };
        assert!(Binding::from_site(Some(&gmail)).unwrap().is_none());
        let outlook = |tenant: u128, mailbox: &str| SiteMail {
            firm_id: Uuid::from_u128(1),
            mail: MailProvider::Outlook {
                tenant_id: Uuid::from_u128(tenant),
                client_id: Uuid::from_u128(3),
            },
            mailbox: Some(mailbox.into()),
        };
        assert!(Binding::from_site(Some(&outlook(0, "owner@example.test")))
            .err()
            .unwrap()
            .to_string()
            .contains("tenant"));
        for mailbox in ["owner", "own er@example.test"] {
            assert!(Binding::from_site(Some(&outlook(2, mailbox))).is_err());
        }
        let binding = Binding::from_site(Some(&outlook(2, " owner@example.test ")))
            .unwrap()
            .unwrap();
        assert_eq!(binding.mailbox, "owner@example.test");
        assert_eq!(
            binding.identity_endpoint(PRODUCTION.identity, "token"),
            format!(
                "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
                Uuid::from_u128(2)
            )
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn without_a_keychain_setup_and_access_report_the_missing_store() {
        let site = SiteMail {
            firm_id: Uuid::from_u128(1),
            mail: MailProvider::Outlook {
                tenant_id: Uuid::from_u128(2),
                client_id: Uuid::from_u128(3),
            },
            mailbox: Some("owner@example.test".into()),
        };
        let binding = Binding::from_site(Some(&site)).unwrap().unwrap();
        assert!(binding.setup().is_err());
        assert!(binding.access(&http_client().unwrap()).await.is_err());
    }

    fn owner_binding() -> Binding {
        let site = SiteMail {
            firm_id: Uuid::from_u128(1),
            mail: MailProvider::Outlook {
                tenant_id: Uuid::from_u128(2),
                client_id: Uuid::from_u128(3),
            },
            mailbox: Some("owner@example.test".into()),
        };
        Binding::from_site(Some(&site)).unwrap().unwrap()
    }

    /// Microsoft's token door for the bound tenant and the Graph profile.
    async fn microsoft(refresh: Option<&str>, mailbox: &str) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!("/{}/oauth2/v2.0/token", Uuid::from_u128(2))))
            .respond_with(grant("Bearer", refresh))
            .mount(&server)
            .await;
        Mock::given(path("/me"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "mail": mailbox })),
            )
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn access_needs_a_stored_credential_and_keeps_only_a_verified_rotation() {
        let binding = owner_binding();
        let http = http_client().unwrap();
        let account = binding.storage_key();
        let store = MemoryStore::default();
        let server = microsoft(Some("rotated-refresh"), "owner@example.test").await;
        let doors = |uri| Doors {
            store: &store,
            identity: uri,
            graph: uri,
        };
        let uri = server.uri();
        let missing = binding.access_through(&doors(&uri), &http).await;
        assert!(missing.unwrap_err().to_string().contains("mail login"));
        binding.setup_in(&store).unwrap();
        assert!(binding.setup_in(&MemoryStore::locked()).is_err());

        store
            .write(TOKEN_SERVICE, &account, "stored-refresh")
            .unwrap();
        binding.setup_in(&store).unwrap();
        let other = microsoft(Some("foreign-refresh"), "other@example.test").await;
        let foreign = other.uri();
        assert!(binding
            .access_through(&doors(&foreign), &http)
            .await
            .is_err());
        let kept = store.stored(TOKEN_SERVICE, &account);
        assert_eq!(kept.as_deref(), Some("stored-refresh"));

        let access = binding.access_through(&doors(&uri), &http).await.unwrap();
        assert_eq!(access, "fake-access");
        let rotated = store.stored(TOKEN_SERVICE, &account);
        assert_eq!(rotated.as_deref(), Some("rotated-refresh"));
        // Microsoft may leave the stored credential in force.
        let unrotated = microsoft(None, "owner@example.test").await.uri();
        binding
            .access_through(&doors(&unrotated), &http)
            .await
            .unwrap();
        let kept = store.stored(TOKEN_SERVICE, &account);
        assert_eq!(kept.as_deref(), Some("rotated-refresh"));
    }

    /// A terminal reaches the browser step, and a machine that cannot open
    /// one stores nothing.
    #[tokio::test]
    async fn a_login_whose_browser_does_not_open_stops() {
        if crate::test_paths::run_on_terminal(
            concat!(
                module_path!(),
                "::a_login_whose_browser_does_not_open_stops"
            ),
            "",
        ) {
            return;
        }
        let empty = tempfile::tempdir().unwrap();
        std::env::set_var("PATH", empty.path());
        let error = owner_binding().login().await.unwrap_err();
        assert!(error.to_string().contains("could not open"), "{error:#}");
    }

    /// Plays the lawyer's browser: checks the request and follows it back to
    /// the loopback redirect.
    fn consenting_browser(url: &str) -> bool {
        let url = Url::parse(url).unwrap();
        let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert_eq!(pairs["login_hint"], "owner@example.test");
        assert_eq!(pairs["scope"], SCOPES);
        let port = Url::parse(&pairs["redirect_uri"]).unwrap().port().unwrap();
        let back = format!(
            "http://127.0.0.1:{port}/?state={}&code=synthetic-code",
            pairs["state"]
        );
        tokio::spawn(async move { reqwest::get(back).await });
        true
    }

    #[tokio::test]
    async fn sign_in_stores_a_credential_only_for_the_bound_mailbox() {
        let binding = owner_binding();
        let account = binding.storage_key();
        let store = MemoryStore::default();
        for (refresh, mailbox) in [
            (Some("fake-refresh"), "other@example.test"),
            (None, "owner@example.test"),
        ] {
            let server = microsoft(refresh, mailbox).await;
            let uri = server.uri();
            let doors = Doors {
                store: &store,
                identity: &uri,
                graph: &uri,
            };
            assert!(binding.sign_in(&doors, &consenting_browser).await.is_err());
            let unopened = binding.sign_in(&doors, &|_| false).await.unwrap_err();
            assert!(unopened.to_string().contains("could not open"));
            assert!(store.stored(TOKEN_SERVICE, &account).is_none());
        }
        let nowhere = Doors {
            store: &store,
            identity: "",
            graph: "",
        };
        assert!(binding
            .sign_in(&nowhere, &consenting_browser)
            .await
            .is_err());
        let server = microsoft(Some("fake-refresh"), "owner@example.test").await;
        let uri = server.uri();
        let doors = Doors {
            store: &store,
            identity: &uri,
            graph: &uri,
        };
        binding.sign_in(&doors, &consenting_browser).await.unwrap();
        let kept = store.stored(TOKEN_SERVICE, &account);
        assert_eq!(kept.as_deref(), Some("fake-refresh"));
        let request = &server.received_requests().await.unwrap()[0];
        let body = String::from_utf8_lossy(&request.body);
        assert!(body.contains("code=synthetic-code"));
        assert!(body.contains("code_verifier="));
        assert!(body.contains("redirect_uri=http%3A%2F%2Flocalhost"));
    }

    #[tokio::test]
    async fn a_refresh_redeems_the_stored_credential_for_the_bound_mailbox_only() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .and(body_string_contains("refresh_token=stored-refresh"))
            .and(body_string_contains(format!(
                "client_id={}",
                Uuid::from_u128(3)
            )))
            .respond_with(grant("Bearer", Some("rotated-refresh")))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .and(header("authorization", "Bearer fake-access"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"mail":"owner@example.test"})),
            )
            .mount(&server)
            .await;
        let site = |mailbox: &str| SiteMail {
            firm_id: Uuid::from_u128(1),
            mail: MailProvider::Outlook {
                tenant_id: Uuid::from_u128(2),
                client_id: Uuid::from_u128(3),
            },
            mailbox: Some(mailbox.into()),
        };
        let endpoint = format!("{}/token", server.uri());
        let graph = format!("{}/v1.0", server.uri());
        let client = http_client().unwrap();
        let owner = Binding::from_site(Some(&site("owner@example.test")))
            .unwrap()
            .unwrap();
        let granted = owner
            .refresh(&client, &endpoint, &graph, "stored-refresh")
            .await
            .unwrap();
        assert_eq!(granted.access_token, "fake-access");
        assert_eq!(granted.refresh_token.as_deref(), Some("rotated-refresh"));
        let other = Binding::from_site(Some(&site("other@example.test")))
            .unwrap()
            .unwrap();
        let error = other
            .refresh(&client, &endpoint, &graph, "stored-refresh")
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("differs"), "{error}");
    }

    #[tokio::test]
    async fn a_login_code_redeems_to_a_refresh_credential_for_the_bound_mailbox() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("grant_type=authorization_code"))
            .and(body_string_contains("code=issued-code"))
            .and(body_string_contains("code_verifier=synthetic-verifier"))
            .respond_with(grant("Bearer", Some("issued-refresh")))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(grant("Bearer", None))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"mail":"owner@example.test"})),
            )
            .mount(&server)
            .await;
        let binding = Binding::from_site(Some(&SiteMail {
            firm_id: Uuid::from_u128(1),
            mail: MailProvider::Outlook {
                tenant_id: Uuid::from_u128(2),
                client_id: Uuid::from_u128(3),
            },
            mailbox: Some("owner@example.test".into()),
        }))
        .unwrap()
        .unwrap();
        let endpoint = format!("{}/token", server.uri());
        let graph = format!("{}/v1.0", server.uri());
        let client = http_client().unwrap();
        let exchange = |code: &'static str| {
            [
                ("code", code),
                ("redirect_uri", "http://localhost:1"),
                ("code_verifier", "synthetic-verifier"),
            ]
        };
        let refresh = binding
            .redeem(&client, &endpoint, &graph, &exchange("issued-code"))
            .await
            .unwrap();
        assert_eq!(refresh, "issued-refresh");
        let error = binding
            .redeem(&client, &endpoint, &graph, &exchange("other-code"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("refresh credential"), "{error}");
        let error = binding.login().await.unwrap_err();
        assert!(
            error.to_string().contains("interactive terminal"),
            "{error}"
        );
    }

    #[test]
    fn keychain_keys_are_bound_to_each_firm_tenant_client_and_mailbox() {
        let site = SiteMail {
            firm_id: Uuid::from_u128(1),
            mail: MailProvider::Outlook {
                tenant_id: Uuid::from_u128(2),
                client_id: Uuid::from_u128(3),
            },
            mailbox: Some("Owner@Example.test".into()),
        };
        let binding = Binding::from_site(Some(&site)).unwrap().unwrap();
        assert_eq!(
            binding.storage_key(),
            format!(
                "{}:{}:{}:owner@example.test",
                Uuid::from_u128(1),
                Uuid::from_u128(2),
                Uuid::from_u128(3)
            )
        );
        assert!(Binding::from_site(Some(&SiteMail {
            mailbox: None,
            ..site
        }))
        .is_err());
    }
}
