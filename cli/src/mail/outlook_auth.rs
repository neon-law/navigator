//! Delegated Microsoft authorization for one verified Firm mailbox.

use std::io::IsTerminal as _;
use std::time::Duration;

use anyhow::{anyhow, ensure, Context, Result};
use model::mail_provider::MailProvider;
use serde::Deserialize;
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

use super::{keychain_read, keychain_write, login, provider_settings::SiteMail};

const TOKEN_SERVICE: &str = "com.neonlaw.navigator.outlook.refresh-token";
const SCOPES: &str = "Mail.ReadWrite offline_access User.Read";
pub(super) const GRAPH_API: &str = "https://graph.microsoft.com/v1.0";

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

    fn identity_endpoint(&self, action: &str) -> String {
        format!(
            "https://login.microsoftonline.com/{}/oauth2/v2.0/{action}",
            self.tenant_id
        )
    }

    pub fn setup(&self) -> Result<()> {
        let stored = saved_credential(&self.storage_key())?.is_some();
        println!(
            "Outlook draft-only setup for navigator mail\n  Tenant: {}\n  Public client: {}\n  Refresh credential: {}",
            self.tenant_id,
            self.client_id,
            if stored { "stored" } else { "missing (run navigator mail login)" }
        );
        Ok(())
    }

    pub async fn access(&self, client: &reqwest::Client) -> Result<String> {
        let account = self.storage_key();
        let refresh = saved_credential(&account)?
            .context("Outlook authorization is missing; run navigator mail login")?;
        let id = self.client_id.to_string();
        let grant = token(
            client,
            &self.identity_endpoint("token"),
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &id),
                ("refresh_token", &refresh),
                ("scope", SCOPES),
            ],
        )
        .await?;
        verify_mailbox(client, GRAPH_API, &grant.access_token, &self.mailbox).await?;
        if let Some(rotated) = grant.refresh_token {
            keychain_write(TOKEN_SERVICE, &account, &rotated)?;
        }
        Ok(grant.access_token)
    }

    pub async fn login(&self) -> Result<()> {
        ensure!(
            std::io::stdin().is_terminal(),
            "Outlook login requires an interactive terminal"
        );
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("open the Outlook loopback listener")?;
        let redirect = format!("http://localhost:{}", listener.local_addr()?.port());
        let verifier = login::pkce_verifier();
        let state = login::random_state();
        let id = self.client_id.to_string();
        let authorization = Url::parse_with_params(
            &self.identity_endpoint("authorize"),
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
            crate::host::open_browser(authorization.as_str()),
            "could not open the Outlook authorization page"
        );
        let code = login::wait_for_provider_code(&listener, &state, "Outlook").await?;
        let client = http_client()?;
        let grant = token(
            &client,
            &self.identity_endpoint("token"),
            &[
                ("grant_type", "authorization_code"),
                ("client_id", &id),
                ("code", &code),
                ("redirect_uri", &redirect),
                ("code_verifier", &verifier),
                ("scope", SCOPES),
            ],
        )
        .await?;
        verify_mailbox(&client, GRAPH_API, &grant.access_token, &self.mailbox).await?;
        let refresh_token = grant
            .refresh_token
            .context("Microsoft did not issue a refresh credential")?;
        keychain_write(TOKEN_SERVICE, &self.storage_key(), &refresh_token)?;
        println!("Outlook draft-only authorization stored for the verified Navigator mailbox.");
        Ok(())
    }
}

fn saved_credential(key: &str) -> Result<Option<String>> {
    #[cfg(target_os = "macos")]
    let _interaction_disabled = (!std::io::stdin().is_terminal())
        .then(security_framework::os::macos::keychain::SecKeychain::disable_user_interaction)
        .transpose()
        .context("Outlook Keychain access unavailable; run navigator mail login interactively")?;
    keychain_read(TOKEN_SERVICE, key)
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
