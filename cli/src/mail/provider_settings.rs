//! Firm mail selection on the authenticated deployment.

use anyhow::{ensure, Context, Result};
use model::mail_provider::MailProvider;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
pub(super) struct SiteMail {
    pub firm_id: Uuid,
    pub mail: MailProvider,
    pub mailbox: Option<String>,
}

pub(super) async fn selected(host: Option<&str>) -> Result<Option<SiteMail>> {
    let credentials = crate::credentials::load(&crate::credentials::default_credentials_path())?;
    let inferred = selected_host(host);
    let host = inferred.as_deref();
    if host.is_none() && credentials.hosts.is_empty() {
        return Ok(None);
    }
    let (base, token) = crate::remote::resolve(host)?;
    read(&base, &token).await.map(Some)
}

pub(super) fn selected_host(explicit: Option<&str>) -> Option<String> {
    let manifest_host = crate::projects::manifest::read(std::path::Path::new("."))
        .and_then(|manifest| manifest.host);
    explicit
        .map(str::to_owned)
        .or_else(|| std::env::var("NAVIGATOR_MAIL_HOST").ok())
        .or(manifest_host)
}

pub(super) async fn read(base: &str, token: &str) -> Result<SiteMail> {
    let settings: SiteMail = crate::remote::authenticated_client_builder(base)?
        .timeout(std::time::Duration::from_secs(15))
        .build()?
        .get(format!("{base}/app/api/mail-provider"))
        .bearer_auth(token)
        .send()
        .await
        .context("read the Firm Mail Provider")?
        .error_for_status()
        .context("the Firm Mail Provider is unavailable to this login")?
        .json()
        .await
        .context("decode the Firm Mail Provider")?;
    ensure!(
        !settings.firm_id.is_nil(),
        "invalid Firm Mail Provider scope"
    );
    Ok(settings)
}

pub(super) fn check_outlook_setup_inputs(
    account: Option<&str>,
    client: Option<&str>,
    gcp_project: Option<&str>,
    secret: Option<&str>,
) -> Result<()> {
    ensure!(
        account.is_none() && client.is_none() && gcp_project.is_none() && secret.is_none(),
        "this Firm uses Outlook; Gmail account, client, and Secret Manager settings do not apply"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        matchers::{header, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[tokio::test]
    async fn setup_uses_the_authenticated_site_and_refuses_gmail_settings_for_outlook() {
        let server = MockServer::start().await;
        let firm = Uuid::new_v4();
        let tenant_id = Uuid::new_v4();
        let client_id = Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .and(header("authorization", "Bearer synthetic-session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "firm_id": firm,
                "mail": {"provider":"outlook", "tenant_id":tenant_id, "client_id":client_id}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let provider = read(&server.uri(), "synthetic-session").await.unwrap();
        assert_eq!(provider.firm_id, firm);
        assert_eq!(
            provider.mail,
            MailProvider::Outlook {
                tenant_id,
                client_id
            }
        );
        assert!(check_outlook_setup_inputs(
            Some("lawyer@example.test"),
            Some("google-client"),
            None,
            None
        )
        .is_err());
        assert!(check_outlook_setup_inputs(None, None, None, None).is_ok());
    }
}
