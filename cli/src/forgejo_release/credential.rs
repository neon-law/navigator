//! Credentials used by Forgejo API clients. The kubelet rotates a projected
//! service-account token by replacing its file. Open it for every request.

use anyhow::{ensure, Context, Result};
#[cfg(test)]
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
    #[must_use]
    pub fn operator(origin: &str) -> Self {
        Self::Git(origin.to_owned())
    }

    /// Use the workload projection mounted by the deployment.
    #[must_use]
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
                let raw =
                    std::fs::read_to_string(path).context("read projected Forgejo identity")?;
                let value = raw.trim();
                model::forgejo_projection::validate(value, None)?;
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
use project_scaffold::forgejo_release::validate_origin;

/// The password git's credential helpers hold for a forge origin. The helper
/// is asked with prompting off, so a missing credential fails fast instead of
/// hanging an agent shell; the value is returned to the caller and appears in
/// no message. `env` lets a test isolate git's configuration.
pub(crate) fn git_credential_token(root: &str, env: &[(&str, &str)]) -> Result<String> {
    git_credential(root, env).map(|(token, _)| token)
}

pub(crate) fn git_credential_expiry(root: &str) -> Result<i64> {
    git_credential(root, &[]).map(|(_, expires)| expires)
}

/// Inspect only the platform keychain. An OAuth helper can refresh, persist,
/// or prompt even during a credential fill.
pub(crate) fn cached_git_credential(root: &str) -> Result<(String, i64)> {
    let (token, expiration, _) = read_git_credential(root, &[], true)?;
    Ok((token, expiration))
}

pub(crate) fn cached_git_http_auth(root: &str) -> Result<(String, String)> {
    let (token, _, user) = read_git_credential(root, &[], true)?;
    Ok((
        user.context("cached Forgejo credential has no Git username")?,
        token,
    ))
}

/// Store a minted credential under the origin, with its expiry, so git and
/// [`cached_git_credential`] find it for exactly as long as it stays
/// push-ready. `env` lets a test isolate git's configuration.
pub(crate) fn approve_git_credential(
    root: &str,
    username: &str,
    password: &str,
    expires_at: i64,
    env: &[(&str, &str)],
) -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let url = validate_origin(root)?;
    let host = url.host_str().context("Forgejo origin needs a host")?;
    let authority = url
        .port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
    let mut child = Command::new("git")
        .args(["credential", "approve"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("run git credential approve")?;
    child
        .stdin
        .take()
        .context("git credential stdin")?
        .write_all(
            format!(
                "protocol={}\nhost={authority}\nusername={username}\npassword={password}\npassword_expiry_utc={expires_at}\n\n",
                url.scheme()
            )
            .as_bytes(),
        )?;
    ensure!(
        child.wait_with_output()?.status.success(),
        "git credential approve failed for {authority}"
    );
    Ok(())
}

fn git_credential(root: &str, env: &[(&str, &str)]) -> Result<(String, i64)> {
    let (token, expiration, _) = read_git_credential(root, env, false)?;
    Ok((token, expiration))
}

fn read_git_credential(
    root: &str,
    env: &[(&str, &str)],
    cached_only: bool,
) -> Result<(String, i64, Option<String>)> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let url = validate_origin(root)?;
    let host = url.host_str().context("Forgejo origin needs a host")?;
    let authority = url
        .port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
    let missing = || {
        format!(
            "no usable Forgejo credential for {authority}: store the `{}` token with `git credential approve` (docs/project-repositories.md#the-navigator-release-token)",
            crate::projects::release_review::TOKEN_NAME
        )
    };
    let mut command = Command::new("git");
    if cached_only {
        command.args(["-c", "credential.helper="]);
        #[cfg(target_os = "macos")]
        command.args(["-c", "credential.helper=osxkeychain"]);
    }
    // Git's interactive flag only controls Git itself. Keep git-credential-oauth
    // able to refresh, but prevent its interactive fallback from opening a tab.
    let no_browser = format!("credential.{root}.oauthBrowser=/usr/bin/false");
    let mut child = command
        .args([
            "-c",
            &no_browser,
            "-c",
            "credential.interactive=false",
            "credential",
            "fill",
        ])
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
    let field = |key: &str| {
        credential.lines().find_map(|line| {
            let (name, value) = line.split_once('=')?;
            (name == key).then_some(value)
        })
    };
    ensure!(
        field("protocol") == Some(url.scheme()) && field("host") == Some(authority.as_str()),
        "{}",
        missing()
    );
    // The standing `navigator-release` token carries no expiry and never
    // needs renewal. A credential that does carry one is a minted session
    // and stays within its one-hour lifetime.
    let expires = match field("password_expiry_utc") {
        None => i64::MAX,
        Some(value) => {
            let expires = value.parse::<i64>().ok().with_context(missing)?;
            let ttl = expires.saturating_sub(chrono::Utc::now().timestamp());
            ensure!((1..=3600).contains(&ttl), "{}", missing());
            expires
        }
    };
    field("password")
        .filter(|password| !password.is_empty())
        .map(|password| {
            (
                password.to_owned(),
                expires,
                field("username").map(str::to_owned),
            )
        })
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
