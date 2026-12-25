//! Application Default Credentials (ADC) bridge for [`super::client::GcpClient`].
//!
//! Real `devx gcp setup` runs authenticate via `google-cloud-auth`'s
//! `DefaultTokenSourceProvider`, which handles user-creds /
//! service-account / metadata-server discovery internally, with the
//! `gcloud` CLI as a documented fallback (see [`cloud::gcloud`]).
//! Tests and dry-runs use [`super::client::StaticToken`] instead — see
//! [`super::client`] for the trait.
//!
//! Set `DEVX_GCP_FAKE_TOKEN=1` to skip both and use a placeholder
//! bearer token — useful for exercising the binary against a
//! `wiremock` server without real GCP credentials.

use std::sync::Arc;

use anyhow::{Context, Result};

use super::client::{ClientError, StaticToken, TokenProvider};

/// Build a token provider: ADC first, then the `gcloud` CLI.
///
/// The fallback itself lives in [`cloud::gcloud`], which documents why it
/// is load-bearing and which shares it with the GCS storage client — the
/// same `google-cloud-auth` gap sinks both.
pub async fn adc_token_provider() -> Result<Arc<dyn TokenProvider>> {
    if std::env::var_os("DEVX_GCP_FAKE_TOKEN").is_some() {
        return Ok(Arc::new(StaticToken("unused".into())));
    }
    match AdcToken::new().await {
        Ok(token) => Ok(Arc::new(token)),
        Err(adc_error) => match cloud::gcloud::probe() {
            Ok(()) => {
                eprintln!(
                    "==> Application Default Credentials unavailable ({adc_error:#}); \
                     using `gcloud auth print-access-token` instead"
                );
                Ok(Arc::new(GcloudToken))
            }
            Err(gcloud_error) => Err(adc_error.context(format!(
                "`gcloud auth print-access-token` is not usable either: {gcloud_error}"
            ))),
        },
    }
}

/// ADC-backed [`TokenProvider`]. Wraps `google-cloud-auth`'s
/// `DefaultTokenSourceProvider`, which handles user-creds /
/// service-account / metadata-server discovery internally.
struct AdcToken {
    source: Arc<dyn google_cloud_token::TokenSource>,
}

impl AdcToken {
    async fn new() -> Result<Self> {
        let scopes: [&str; 1] = ["https://www.googleapis.com/auth/cloud-platform"];
        let config = google_cloud_auth::project::Config::default().with_scopes(&scopes);
        let provider = google_cloud_auth::token::DefaultTokenSourceProvider::new(config)
            .await
            .context("acquire Application Default Credentials")?;
        Ok(Self {
            source: google_cloud_token::TokenSourceProvider::token_source(&provider),
        })
    }
}

#[async_trait::async_trait]
impl TokenProvider for AdcToken {
    async fn token(&self) -> std::result::Result<String, ClientError> {
        // `TokenSource::token()` returns `"Bearer <token>"`; strip
        // the prefix so callers can use `reqwest::bearer_auth`.
        let raw = self.source.token().await;
        let raw = raw.map_err(|e| ClientError::Auth(e.to_string()))?;
        Ok(raw.strip_prefix("Bearer ").unwrap_or(&raw).to_string())
    }
}

/// [`TokenProvider`] backed by [`cloud::gcloud::access_token`].
struct GcloudToken;

#[async_trait::async_trait]
impl TokenProvider for GcloudToken {
    async fn token(&self) -> std::result::Result<String, ClientError> {
        // `spawn_blocking` because this runs inside the async client's
        // request path; a subprocess on the reactor thread would stall
        // every other in-flight call.
        let token = tokio::task::spawn_blocking(cloud::gcloud::access_token).await;
        token
            .context("join gcloud token task")
            .flatten()
            .map_err(|e| ClientError::Auth(format!("{e:#}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Put a stand-in `gcloud` running `body` first on PATH.
    fn fake_gcloud(dir: &std::path::Path, body: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("gcloud");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", dir.display()));
    }

    /// The credential library's token arrives as a whole header value.
    #[tokio::test]
    async fn an_application_default_token_loses_its_scheme_and_a_failed_one_is_an_auth_error() {
        #[derive(Debug)]
        struct Fixed(Option<&'static str>);
        #[async_trait::async_trait]
        impl google_cloud_token::TokenSource for Fixed {
            async fn token(
                &self,
            ) -> std::result::Result<String, Box<dyn std::error::Error + Send + Sync>> {
                self.0
                    .map(str::to_owned)
                    .ok_or_else(|| "metadata is down".into())
            }
        }
        let token = |fixed| async move {
            let source = Arc::new(Fixed(fixed));
            AdcToken { source }.token().await
        };
        assert_eq!(token(Some("Bearer synthetic")).await.unwrap(), "synthetic");
        let error = token(None).await.unwrap_err();
        assert!(matches!(error, ClientError::Auth(why) if why == "metadata is down"));
    }

    #[tokio::test]
    async fn application_default_credentials_come_before_the_gcloud_login() {
        std::env::remove_var("DEVX_GCP_FAKE_TOKEN");
        let bin = tempfile::tempdir().unwrap();
        fake_gcloud(bin.path(), "echo gcloud-token");
        let (refused, _identity) = crate::test_https::offline_google().await;
        let provider = adc_token_provider().await.unwrap();
        let token = provider.token().await;
        std::env::remove_var("GOOGLE_APPLICATION_CREDENTIALS_JSON");
        assert!(token.unwrap().ends_with("runtime-identity"));
        assert!(refused.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_unusable_credential_falls_back_to_gcloud_and_names_both_when_neither_works() {
        std::env::remove_var("DEVX_GCP_FAKE_TOKEN");
        std::env::set_var("GOOGLE_APPLICATION_CREDENTIALS_JSON", "{}");
        let bin = tempfile::tempdir().unwrap();
        fake_gcloud(bin.path(), "echo gcloud-token");
        let provider = adc_token_provider().await.unwrap();
        let token = provider.token().await;
        assert!(token.is_ok_and(|token| token == "gcloud-token"));

        fake_gcloud(bin.path(), "exit 1");
        assert!(matches!(provider.token().await, Err(ClientError::Auth(_))));
        let neither = adc_token_provider().await.err().unwrap();
        std::env::remove_var("GOOGLE_APPLICATION_CREDENTIALS_JSON");
        let message = format!("{neither:#}");
        assert!(message.contains("is not usable either"));
        assert!(message.contains("acquire Application Default Credentials"));
    }
}
