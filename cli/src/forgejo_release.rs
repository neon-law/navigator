//! Mirror a published Navigator release through Git OAuth or the Navigator site.

mod credential;
pub use credential::Credential;
pub(crate) use credential::{
    approve_git_credential, cached_git_credential, cached_git_http_auth, git_credential,
    git_credential_expiry, git_credential_token,
};
pub use project_scaffold::forgejo_release::release_version;

use std::{borrow::Cow, future::Future, time::Duration};

use anyhow::{bail, Context, Result};
use project_scaffold::forgejo_release::{
    Mirrored, OrganizationUnreadable, ReleaseCredential, MIRROR_PATH,
};

pub type Registry = project_scaffold::forgejo_release::Registry<Credential>;

impl ReleaseCredential for Credential {
    fn read(&self) -> impl Future<Output = Result<Cow<'_, str>>> + Send {
        std::future::ready(self.read())
    }
}

/// Legacy Hudson command entry point.
pub fn run(url: &str, version: &str) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run_mirror(url, version, None))
}

pub(crate) async fn run_mirror(url: &str, version: &str, host: Option<&str>) -> Result<()> {
    let registry = Registry::with_credential(url, Credential::operator(url))?;
    let result = if let Some(host) = host {
        publish(host, url, version).await?
    } else {
        mirror_or_publish(&registry, version, || async {
            let project = crate::projects::manifest::read(&std::env::current_dir()?);
            let (site, session) =
                crate::remote::resolve(project.as_ref().and_then(|m| m.host.as_deref()))?;
            publish_to_site(&site, &session, url, version).await
        })
        .await?
    };
    match result {
        Mirrored::Present => println!("The release is already mirrored"),
        Mirrored::Uploaded => println!("The release was mirrored and its SHA-256 verified"),
    }
    Ok(())
}

async fn mirror_or_publish<F>(
    registry: &Registry,
    version: &str,
    owner_publish: impl FnOnce() -> F,
) -> Result<Mirrored>
where
    F: Future<Output = Result<Mirrored>>,
{
    match registry.ensure(version).await {
        Err(error) if error.is::<OrganizationUnreadable>() => owner_publish()
            .await
            .context("Git OAuth cannot read the release organization; use a Navigator Owner session (select the site with --host)"),
        result => result,
    }
}

pub(crate) async fn publish(host: &str, forge: &str, version: &str) -> Result<Mirrored> {
    let (site, session) = crate::remote::resolve(Some(host))?;
    publish_to_site(&site, &session, forge, version).await
}

async fn publish_to_site(
    site: &str,
    session: &str,
    forge: &str,
    version: &str,
) -> Result<Mirrored> {
    release_version(version)?;
    let response = crate::remote::authenticated_client_builder(site)?
        .timeout(Duration::from_mins(20))
        .build()?
        .post(format!("{site}{MIRROR_PATH}"))
        .bearer_auth(session)
        .json(&serde_json::json!({ "forge": forge, "version": version }))
        .send()
        .await
        .context("contact the Navigator release publisher")?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        bail!("{}", crate::remote::server_error(status, &text));
    }
    let body: serde_json::Value = serde_json::from_str(&text)?;
    match body["uploaded"].as_bool() {
        Some(true) => Ok(Mirrored::Uploaded),
        Some(false) => Ok(Mirrored::Present),
        None => bail!("the site did not return a Forgejo release publication receipt"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const VERSION: &str = "26.11.5";

    #[tokio::test]
    async fn a_denied_git_organization_read_uses_the_owner_session() {
        let forge = MockServer::start().await;
        let site = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/navigator"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&forge)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(201))
            .expect(0)
            .mount(&forge)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/forgejo/releases/mirror"))
            .and(header("authorization", "Bearer synthetic-owner-session"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "forge": forge.uri(), "version": VERSION,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploaded": true,
            })))
            .expect(1)
            .mount(&site)
            .await;
        let registry = Registry::new(&forge.uri(), "synthetic".into()).unwrap();
        let result = mirror_or_publish(&registry, VERSION, || async {
            publish_to_site(
                &site.uri(),
                "synthetic-owner-session",
                &forge.uri(),
                VERSION,
            )
            .await
        })
        .await
        .unwrap();
        assert_eq!(result, Mirrored::Uploaded);
    }

    #[tokio::test]
    async fn a_named_host_publishes_through_its_stored_owner_session() {
        for uploaded in [false, true] {
            let site = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/app/api/forgejo/releases/mirror"))
                .and(header("authorization", "Bearer synthetic-token"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "uploaded": uploaded,
                })))
                .expect(1)
                .mount(&site)
                .await;
            let _login = crate::test_paths::stored_login(&site.uri());
            run_mirror("https://forge.example.test", VERSION, Some(&site.uri()))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn the_site_must_answer_with_a_publication_receipt() {
        let site = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/forgejo/releases/mirror"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .up_to_n_times(1)
            .mount(&site)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/forgejo/releases/mirror"))
            .respond_with(
                ResponseTemplate::new(403)
                    .set_body_json(serde_json::json!({"error": "owner required"})),
            )
            .mount(&site)
            .await;
        let forge = "https://forge.example.test";
        let error = publish_to_site(&site.uri(), "session", forge, VERSION)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("publication receipt"), "{error}");
        let error = publish_to_site(&site.uri(), "session", forge, VERSION)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("403"), "{error}");
        assert!(
            publish_to_site(&site.uri(), "session", forge, "not a version")
                .await
                .is_err()
        );
    }

    /// `CodeQL` treats every value parsed from the command line as a secret
    /// (`rust/cleartext-logging`); the verb's report must not print one.
    #[test]
    fn the_mirror_report_does_not_echo_the_version_flag() {
        let source = include_str!("forgejo_release.rs");
        let run = &source[source.find("pub fn run(").unwrap()..];
        let run = &run[..run.find("\n}\n").unwrap()];
        let echoes = |line: &str| line.contains("println!") && line.contains("{version}");
        assert!(!run.lines().any(echoes), "{run}");
    }

    /// With no `--host`, a release the operator cannot read is published
    /// through the site the current checkout names.
    #[tokio::test]
    async fn a_checkout_names_the_site_that_publishes_a_denied_release() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_checkout_names_the_site_that_publishes_a_denied_release"
        )) {
            return;
        }
        let (forge, site) = (MockServer::start().await, MockServer::start().await);
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/navigator"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&forge)
            .await;
        Mock::given(method("POST"))
            .and(path(MIRROR_PATH))
            .and(header("authorization", "Bearer synthetic-token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"uploaded": true})),
            )
            .expect(1)
            .mount(&site)
            .await;
        let _login = crate::test_paths::stored_login(&site.uri());
        let dir = tempfile::tempdir().unwrap();
        let host = site.uri();
        let manifest = format!("project:\n  name: sample-matter\n  host: {host}\n");
        std::fs::write(dir.path().join("navigator.yaml"), manifest).unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let config = dir.path().join("gitconfig");
        let helper = "!f() { printf 'username=pat\\npassword=synthetic\\n'; }; f";
        std::fs::write(&config, format!("[credential]\n\thelper = \"{helper}\"\n")).unwrap();
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        run_mirror(&forge.uri(), VERSION, None).await.unwrap();
    }

    #[test]
    fn the_blocking_entry_point_refuses_a_forge_without_tls() {
        assert!(super::run("http://forge.example.test", VERSION).is_err());
    }
}
