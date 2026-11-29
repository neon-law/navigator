//! Credentials used by Forgejo API clients. The kubelet rotates a projected
//! service-account token by replacing its file. Open it for every request.

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::borrow::Cow;
use std::path::PathBuf;

#[derive(Clone)]
pub enum Credential {
    Supplied(String),
    Projected(PathBuf),
    Git(String),
}

impl Credential {
    /// Use the Git credential helper configured for this operator and origin.
    pub fn operator(origin: &str) -> Self {
        Self::Git(origin.to_owned())
    }

    /// Use the workload projection mounted by the deployment.
    pub fn workload() -> Self {
        Self::Projected(PathBuf::from("/var/run/forgejo-identity/token"))
    }

    /// Forgejo verifies the signature, issuer, integration audience and scope.
    /// Refuse a missing projection or an expired or long-lived value locally.
    pub fn read(&self) -> Result<Cow<'_, str>> {
        match self {
            Self::Git(origin) => git_credential_token(origin, &[]).map(Cow::Owned),
            Self::Supplied(value) => Ok(Cow::Borrowed(value)),
            Self::Projected(path) => {
                let value =
                    std::fs::read_to_string(path).context("read projected Forgejo identity")?;
                let value = value.trim();
                let mut parts = value.split('.');
                let invalid = "invalid projected Forgejo identity";
                ensure!(parts.next().is_some_and(|s| !s.is_empty()), "{invalid}");
                let payload = URL_SAFE_NO_PAD
                    .decode(parts.next().context(invalid)?)
                    .context(invalid)?;
                ensure!(
                    parts.next().is_some_and(|s| !s.is_empty()) && parts.next().is_none(),
                    "{invalid}"
                );
                #[derive(serde::Deserialize)]
                struct Times {
                    iat: i64,
                    exp: i64,
                }
                let times: Times = serde_json::from_slice(&payload).context(invalid)?;
                let now = chrono::Utc::now().timestamp();
                ensure!(
                    times.iat <= now
                        && times.exp > now
                        && times.exp.saturating_sub(times.iat) <= 600,
                    "projected Forgejo identity is outside its ten-minute lifetime"
                );
                Ok(Cow::Owned(value.to_owned()))
            }
        }
    }
}

impl From<String> for Credential {
    fn from(value: String) -> Self {
        Self::Supplied(value)
    }
}

impl From<&str> for Credential {
    fn from(value: &str) -> Self {
        Self::Supplied(value.to_owned())
    }
}
pub(super) fn validate_origin(origin: &str) -> Result<url::Url> {
    let url = url::Url::parse(origin).context("parse Forgejo origin")?;
    let loopback = match url.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    ensure!(
        url.has_host()
            && (url.scheme() == "https" || (url.scheme() == "http" && loopback))
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "Forgejo requires an HTTPS origin (HTTP only on loopback)"
    );
    Ok(url)
}

/// The password git's credential helpers hold for a forge origin. The helper
/// is asked with prompting off, so a missing credential fails fast instead of
/// hanging an agent shell; the value is returned to the caller and appears in
/// no message. `env` lets a test isolate git's configuration.
pub(crate) fn git_credential_token(root: &str, env: &[(&str, &str)]) -> Result<String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let url = validate_origin(root)?;
    let host = url.host_str().context("Forgejo origin needs a host")?;
    let authority = url
        .port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
    let missing = || {
        format!(
            "no short-lived Forgejo credential for {authority}: sign in using the Git OAuth helper"
        )
    };
    let mut child = Command::new("git")
        .args(["credential", "fill"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context(missing())?;
    child
        .stdin
        .take()
        .context("git credential stdin")?
        .write_all(format!("protocol={}\nhost={authority}\n\n", url.scheme()).as_bytes())?;
    let output = child.wait_with_output()?;
    ensure!(output.status.success(), "{}", missing());
    let credential = String::from_utf8(output.stdout).map_err(|_| anyhow::anyhow!(missing()))?;
    let expires = credential
        .lines()
        .find_map(|line| line.strip_prefix("password_expiry_utc="))
        .and_then(|value| value.parse::<i64>().ok())
        .with_context(missing)?;
    let ttl = expires.saturating_sub(chrono::Utc::now().timestamp());
    ensure!((1..=3600).contains(&ttl), "{}", missing());
    credential
        .lines()
        .find_map(|line| line.strip_prefix("password="))
        .filter(|password| !password.is_empty())
        .map(str::to_owned)
        .with_context(missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workload_rereads_the_projection_and_stops_when_renewal_is_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        let credential = Credential::Projected(path.clone());
        let now = chrono::Utc::now().timestamp();
        let token = |issued, expires| {
            let times = json!({"iat": issued, "exp": expires});
            format!(
                "header.{}.signature",
                URL_SAFE_NO_PAD.encode(times.to_string())
            )
        };
        assert!(credential.read().is_err());
        for (issued, expires) in [(now - 5, now + 595), (now, now + 600)] {
            let current = token(issued, expires);
            std::fs::write(&path, &current).unwrap();
            assert_eq!(credential.read().unwrap(), current);
        }
        for invalid in [
            token(now - 650, now - 50),
            token(now, now + 3600),
            "static-token".into(),
        ] {
            std::fs::write(&path, invalid).unwrap();
            assert!(credential.read().is_err());
        }
        std::fs::remove_file(path).unwrap();
        assert!(credential.read().is_err());
    }
}
