//! Firm mail selection on the authenticated deployment.

use std::io::Write;
use std::path::Path;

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

#[derive(Deserialize)]
struct ProviderResponse {
    #[serde(flatten)]
    setting: SiteMail,
    project: Option<Uuid>,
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
    read_for(base, token, None).await
}

pub(super) async fn for_project(project: &super::FilingProject) -> Result<SiteMail> {
    let settings = read_for(&project.base, &project.token, Some(project.id)).await?;
    ensure!(
        settings.mailbox.is_some(),
        "the Project mail route requires an enrolled mailbox"
    );
    Ok(settings)
}

pub(super) async fn read_for(base: &str, token: &str, project: Option<Uuid>) -> Result<SiteMail> {
    let query: Vec<_> = project.into_iter().map(|id| ("project", id)).collect();
    let response: ProviderResponse = crate::remote::authenticated_client_builder(base)?
        .timeout(std::time::Duration::from_secs(15))
        .build()?
        .get(format!("{base}/app/api/mail-provider"))
        .query(&query)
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
        !response.setting.firm_id.is_nil(),
        "invalid Firm Mail Provider scope"
    );
    ensure!(
        project.is_none() || response.project == project,
        "the deployment did not verify the Project mail route; use an updated deployment"
    );
    Ok(response.setting)
}

/// The authorized Project mail route agents and Project status read.
pub(crate) async fn project_route(
    base: &str,
    token: &str,
    project: Uuid,
) -> Result<serde_json::Value> {
    Ok(read_for(base, token, Some(project)).await?.route_summary())
}

/// Refresh an informational checkout snapshot from the live, authorized Project.
pub(crate) async fn sync_project_route(
    checkout: &Path,
    base: &str,
    token: &str,
    project: Uuid,
) -> Result<()> {
    write_route(checkout, &read_for(base, token, Some(project)).await?)
}

fn write_route(checkout: &Path, setting: &SiteMail) -> Result<()> {
    let route = setting.route_summary();
    let snapshot = serde_json::json!({
        "provider": route["provider"],
        "reply_from_domain": route["reply_from_domain"],
        "draft_surface": route["draft_surface"],
        "draft_only": true,
    });
    let folder = checkout.join(super::MAIL_DIRECTORY);
    let path = folder.join(".navigator-route.json");
    super::ensure_project_mail_path(checkout, &path)?;
    let mut bytes = serde_json::to_vec_pretty(&snapshot)?;
    bytes.push(b'\n');
    if std::fs::read(&path).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(&bytes)?;
    file.persist(path)
        .context("write the private Firm Mail Provider snapshot")?;
    Ok(())
}

/// Repair is also used offline. Refresh only when this checkout's host has a login.
pub(crate) async fn sync_project_route_from_manifest(checkout: &Path) -> Result<()> {
    let Some(manifest) = crate::projects::manifest::read(checkout) else {
        return Ok(());
    };
    let (Some(host), Some(code)) = (manifest.host.as_deref(), manifest.project.as_deref()) else {
        return Ok(());
    };
    let crate::remote::MatchingSession::Valid(base, token) =
        crate::remote::matching_stored_session(host)?
    else {
        return Ok(());
    };
    let project = crate::projects::surfaces::resolve_project_id(&base, &token, code).await?;
    sync_project_route(checkout, &base, &token, project).await
}

impl SiteMail {
    pub(super) fn route_summary(&self) -> serde_json::Value {
        let (provider, draft_surface) = match self.mail {
            MailProvider::Gmail => ("gmail", "gmail_connector"),
            MailProvider::Outlook { .. } => ("outlook", "navigator_mail"),
        };
        let reply_from_domain = self.mailbox.as_deref().and_then(|address| {
            let (_, domain) = address.rsplit_once('@')?;
            (!domain.is_empty()).then(|| domain.to_ascii_lowercase())
        });
        serde_json::json!({
            "provider": provider,
            "mailbox": self.mailbox,
            "reply_from_domain": reply_from_domain,
            "draft_surface": draft_surface,
            "draft_only": true
        })
    }
}

pub(super) fn check_reference(provider: MailProvider, reference: &str) -> Result<()> {
    let Ok(url) = url::Url::parse(reference) else {
        return Ok(());
    };
    match (provider, url.host_str()) {
        (MailProvider::Gmail, Some("outlook.office.com" | "outlook.office365.com")) => {
            anyhow::bail!(
                "the selected Project uses Gmail; choose a message from its Gmail mailbox"
            )
        }
        (MailProvider::Outlook { .. }, Some("mail.google.com")) => {
            anyhow::bail!(
                "the selected Project uses Outlook; choose a message from its Outlook mailbox"
            )
        }
        _ => Ok(()),
    }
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

    #[tokio::test]
    async fn project_sync_refreshes_the_private_mail_route_after_a_firm_changes_provider() {
        let checkout = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(checkout.path())
            .status()
            .unwrap()
            .success());
        std::fs::write(checkout.path().join(".gitignore"), "/mail/\n").unwrap();

        let project = Uuid::new_v4();
        let firm = Uuid::new_v4();
        let server = MockServer::start().await;
        let route = checkout.path().join("mail/.navigator-route.json");
        for (setting, mailbox, provider, domain) in [
            (
                serde_json::json!({
                    "provider": "outlook",
                    "tenant_id": Uuid::new_v4(),
                    "client_id": Uuid::new_v4()
                }),
                "lawyer@example.test",
                "outlook",
                "example.test",
            ),
            (
                serde_json::json!({"provider": "gmail"}),
                "lawyer@another.example",
                "gmail",
                "another.example",
            ),
        ] {
            server.reset().await;
            Mock::given(method("GET"))
                .and(path("/app/api/mail-provider"))
                .and(wiremock::matchers::query_param(
                    "project",
                    project.to_string(),
                ))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "firm_id": firm, "project": project, "mail": setting, "mailbox": mailbox,
                })))
                .expect(2)
                .mount(&server)
                .await;
            sync_project_route(checkout.path(), &server.uri(), "synthetic-session", project)
                .await
                .unwrap();
            let snapshot: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&route).unwrap()).unwrap();
            assert_eq!(snapshot["provider"], provider);
            assert_eq!(snapshot["reply_from_domain"], domain);
            assert_eq!(snapshot["draft_only"], true);
            assert!(snapshot.get("mailbox").is_none());
            // The same setting read again leaves the snapshot in place.
            let written = std::fs::metadata(&route).unwrap();
            let again = read_for(&server.uri(), "synthetic-session", Some(project)).await;
            write_route(checkout.path(), &again.unwrap()).unwrap();
            let kept = std::fs::metadata(&route).unwrap();
            assert_eq!(kept.modified().unwrap(), written.modified().unwrap());
        }
    }

    #[tokio::test]
    async fn project_mail_route_is_selected_before_contacting_a_mailbox() {
        let server = MockServer::start().await;
        let project = super::super::FilingProject {
            local: None,
            code: "synthetic".to_owned(),
            base: server.uri(),
            token: "synthetic-session".to_owned(),
            id: Uuid::new_v4(),
        };
        let firm = Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .and(wiremock::matchers::query_param("project", project.id.to_string()))
            .and(header("authorization", "Bearer synthetic-session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "firm_id": firm,
                "mail": {"provider":"outlook","tenant_id":Uuid::new_v4(),"client_id":Uuid::new_v4()},
                "project": project.id,
                "mailbox":"lawyer@example.test"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let setting = for_project(&project).await.unwrap();
        assert_eq!(setting.firm_id, firm);
        assert_eq!(
            setting.route_summary(),
            serde_json::json!({
                "provider":"outlook", "mailbox":"lawyer@example.test",
                "reply_from_domain":"example.test", "draft_surface":"navigator_mail",
                "draft_only":true
            })
        );
        assert!(
            check_reference(setting.mail, "https://mail.google.com/mail/u/0/#inbox/abc")
                .unwrap_err()
                .to_string()
                .contains("uses Outlook")
        );
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .and(wiremock::matchers::query_param(
                "project",
                project.id.to_string(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "firm_id": firm,
                "mail": {"provider":"gmail"},
                "project": project.id,
                "mailbox":"lawyer@another.example"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let setting = for_project(&project).await.unwrap();
        assert_eq!(
            setting.route_summary(),
            serde_json::json!({
                "provider":"gmail", "mailbox":"lawyer@another.example",
                "reply_from_domain":"another.example", "draft_surface":"gmail_connector",
                "draft_only":true
            })
        );
        assert!(
            check_reference(setting.mail, "https://mail.google.com/mail/u/0/#inbox/abc").is_ok()
        );
    }

    /// A checkout refreshes its route only for a host it is signed in to.
    #[tokio::test]
    async fn the_manifest_route_refresh_needs_a_declared_project_and_a_login() {
        let checkout = tempfile::tempdir().unwrap();
        sync_project_route_from_manifest(checkout.path())
            .await
            .unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(checkout.path())
            .status()
            .unwrap()
            .success());
        std::fs::write(checkout.path().join(".gitignore"), "/mail/\n").unwrap();
        let project = Uuid::from_u128(4);
        let (server, _login) = crate::projects::test_login::site(
            serde_json::json!([{"id": project, "code": "example"}]),
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/app/api/mail-provider"))
            .and(wiremock::matchers::query_param(
                "project",
                project.to_string(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "firm_id": Uuid::from_u128(1), "project": project,
                "mail": {"provider": "gmail"}, "mailbox": "lawyer@example.test",
            })))
            .expect(1)
            .mount(&server)
            .await;
        let manifest = |host: &str| format!("project:\n  host: {host}\n  name: example\n");
        std::fs::write(
            checkout.path().join("navigator.yaml"),
            manifest("https://unsigned.example.test"),
        )
        .unwrap();
        sync_project_route_from_manifest(checkout.path())
            .await
            .unwrap();
        let route = checkout.path().join("mail/.navigator-route.json");
        assert!(!route.exists());
        std::fs::write(
            checkout.path().join("navigator.yaml"),
            manifest(&server.uri()),
        )
        .unwrap();
        sync_project_route_from_manifest(checkout.path())
            .await
            .unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&route).unwrap()).unwrap();
        assert_eq!(snapshot["provider"], "gmail");
        assert_eq!(snapshot["reply_from_domain"], "example.test");
    }

    #[tokio::test]
    async fn no_session_and_no_manifest_code_leave_the_mail_route_alone() {
        let dir = tempfile::tempdir().unwrap();
        let credentials = dir.path().join("credentials.json");
        let _absent =
            crate::test_paths::Override::new(&crate::test_paths::CREDENTIALS, credentials);
        assert!(selected(None).await.unwrap().is_none());
        for manifest in ["project:\n  name: matter\n", "project: matter\n"] {
            std::fs::write(dir.path().join("navigator.yaml"), manifest).unwrap();
            sync_project_route_from_manifest(dir.path()).await.unwrap();
        }
        assert!(!dir.path().join("mail").exists());
    }
}
