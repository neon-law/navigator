//! Operator-only token fallback for clients that explicitly permit the gcloud identity.
//!
//! ADC and gcloud use separate credential stores. An operator client can probe this fallback when its configured
//! credential is unavailable. Strict archive source, writer and verifier clients never select this provider.
//!
//! GCS operator clients use [`GcloudTokenSourceProvider`]; Hudson's GCP REST client uses [`access_token`] directly.

use std::process::Command;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};

/// Mint an access token with `gcloud auth print-access-token`.
///
/// Minted per call rather than cached: these tokens expire in about an
/// hour, a ship or an upload can outlive that, and the subprocess costs far
/// less than a half-finished rollout failing on an expired bearer.
pub fn access_token() -> Result<String> {
    let out = Command::new("gcloud")
        .args(["auth", "print-access-token"])
        .output()
        .context("run `gcloud auth print-access-token`")?;
    if !out.status.success() {
        return Err(anyhow!(
            "`gcloud auth print-access-token` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if token.is_empty() {
        return Err(anyhow!("`gcloud auth print-access-token` printed nothing"));
    }
    Ok(token)
}

/// Confirm `gcloud` can actually mint a token *now*, so an unauthenticated
/// or absent CLI surfaces at client-construction time with the ADC error
/// still attached, rather than midway through a flow as an opaque
/// per-request auth failure.
pub fn probe() -> Result<()> {
    access_token().map(|_| ())
}

/// A [`google_cloud_token::TokenSourceProvider`] backed by [`access_token`],
/// so `google-cloud-storage`'s client can present the credential `gcloud`
/// already holds.
///
/// This is a token-only identity: it carries no private key and no service
/// account email, so a client built on it can call the JSON API but cannot
/// locally sign a V4 URL.
#[derive(Debug, Clone, Copy)]
pub struct GcloudTokenSourceProvider;

impl google_cloud_token::TokenSourceProvider for GcloudTokenSourceProvider {
    fn token_source(&self) -> Arc<dyn google_cloud_token::TokenSource> {
        Arc::new(GcloudTokenSource {
            fetch: access_token,
        })
    }
}

/// The token source itself. `fetch` is a field rather than a direct call so
/// the header shape can be tested on a machine with no `gcloud` login.
#[derive(Debug, Clone, Copy)]
struct GcloudTokenSource {
    fetch: fn() -> Result<String>,
}

#[async_trait::async_trait]
impl google_cloud_token::TokenSource for GcloudTokenSource {
    async fn token(&self) -> std::result::Result<String, Box<dyn std::error::Error + Send + Sync>> {
        // `spawn_blocking` because this runs inside the storage client's
        // request path; a subprocess on the reactor thread would stall
        // every other in-flight call.
        let token = tokio::task::spawn_blocking(self.fetch)
            .await
            .map_err(|e| format!("join gcloud token task: {e}"))?
            .map_err(|e| format!("{e:#}"))?;
        // `google-cloud-storage` puts this value straight into the
        // `Authorization` header, so it has to carry the scheme the bare
        // CLI output omits. Without the prefix every request 401s.
        Ok(format!("Bearer {token}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{access_token, probe, GcloudTokenSource};
    use google_cloud_token::TokenSource;

    /// The header shape is the difference between a working upload and a
    /// 401: `google-cloud-storage` uses this string verbatim as
    /// `Authorization`, while `gcloud` prints the bare token.
    #[tokio::test]
    async fn the_token_source_emits_a_bearer_header_value() {
        let source = GcloudTokenSource {
            fetch: || Ok("ya29.a0-test".into()),
        };
        assert_eq!(source.token().await.unwrap(), "Bearer ya29.a0-test");
    }

    /// A `gcloud` that stops working mid-flow (an expired login, a revoked
    /// account) must surface its own words, not an empty string the
    /// storage client would send as a header.
    #[tokio::test]
    async fn a_failing_fetch_surfaces_its_reason() {
        let source = GcloudTokenSource {
            fetch: || Err(anyhow::anyhow!("reauthentication required")),
        };
        let err = source.token().await.unwrap_err();
        assert!(
            err.to_string().contains("reauthentication required"),
            "got {err}"
        );
        // A fetch that dies partway is an error too, not a lost request.
        let broken = GcloudTokenSource {
            fetch: || panic!("synthetic fetch failure"),
        };
        let err = broken.token().await.unwrap_err();
        assert!(err.to_string().contains("join gcloud token task"), "{err}");
    }

    /// The provider hands the storage client the `gcloud`-backed source and
    /// mints nothing until a request asks for a token.
    #[test]
    fn the_provider_supplies_the_gcloud_token_source_without_minting() {
        use google_cloud_token::TokenSourceProvider as _;
        let source = super::GcloudTokenSourceProvider.token_source();
        assert!(format!("{source:?}").starts_with("GcloudTokenSource"));
    }

    /// `access_token` is the whole contract of the fallback. A missing command, a refused login and a blank token are
    /// failures, each saying what `gcloud` did; a blank token reported as success would be selected as the credential
    /// and then 401 every request. `probe` decides whether the fallback is offered, so it always agrees. The fake
    /// command is the only one on this test process's `PATH`.
    #[cfg(unix)]
    #[test]
    fn a_refused_or_blank_gcloud_answer_is_never_a_token() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let command = dir.path().join("gcloud");
        let answer = |script: &str| {
            std::fs::write(&command, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o700)).unwrap();
            (access_token(), probe())
        };
        let path = std::env::var_os("PATH");
        std::env::set_var("PATH", dir.path());
        let missing = (access_token(), probe());
        let refused = answer("echo 'login expired' >&2; exit 1");
        let blank = answer("echo");
        let minted = answer("echo synthetic");
        if let Some(path) = path {
            std::env::set_var("PATH", path);
        }
        for (token, probed) in [&missing, &refused, &blank, &minted] {
            assert_eq!(token.is_ok(), probed.is_ok());
        }
        for ((token, _), reason) in [
            (missing, "run `gcloud auth print-access-token`"),
            (refused, "login expired"),
            (blank, "printed nothing"),
        ] {
            assert!(token.unwrap_err().to_string().contains(reason));
        }
        assert!(minted.0.is_ok_and(|value| value == "synthetic"));
    }
}
