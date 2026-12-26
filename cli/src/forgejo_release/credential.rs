//! Credentials used by Forgejo API clients. The kubelet rotates a projected
//! service-account token by replacing its file. Open it for every request.

use anyhow::{ensure, Context, Result};
#[cfg(test)]
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::borrow::Cow;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const GIT_CREDENTIAL_TIMEOUT: Duration = Duration::from_secs(30);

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
/// runs with prompting off and a deadline. Its response stays in memory and
/// diagnostics identify only the Forgejo origin. `env` isolates Git in tests.
pub(crate) fn git_credential_token(root: &str, env: &[(&str, &str)]) -> Result<String> {
    git_credential(root, env).map(|(token, _)| token)
}

pub(crate) fn git_credential_expiry(root: &str) -> Result<i64> {
    git_credential(root, &[]).map(|(_, expires)| expires)
}

/// Inspect only the platform keychain. An OAuth helper can refresh, persist,
/// or prompt even during a credential fill.
pub(crate) fn cached_git_credential(root: &str) -> Result<(String, i64)> {
    let (token, expiration, _) = read_git_credential(root, &[], true, GIT_CREDENTIAL_TIMEOUT)?;
    Ok((token, expiration))
}

pub(crate) fn cached_git_http_auth(root: &str) -> Result<(String, String)> {
    let (token, _, user) = read_git_credential(root, &[], true, GIT_CREDENTIAL_TIMEOUT)?;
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

pub(crate) fn git_credential(root: &str, env: &[(&str, &str)]) -> Result<(String, i64)> {
    let (token, expiration, _) = read_git_credential(root, env, false, GIT_CREDENTIAL_TIMEOUT)?;
    Ok((token, expiration))
}

fn read_git_credential(
    root: &str,
    env: &[(&str, &str)],
    cached_only: bool,
    timeout: Duration,
) -> Result<(String, i64, Option<String>)> {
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
    command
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
        .stderr(Stdio::null());
    let input = format!("protocol={}\nhost={authority}\n\n", url.scheme());
    let output = fill_git_credential(command, input.as_bytes(), timeout).with_context(missing)?;
    let credential = String::from_utf8(output).map_err(|_| anyhow::anyhow!(missing()))?;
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

/// Reap `child` after its group was signalled, and say why the read ended. A
/// group that could not be signalled leaves a helper running, which the error
/// names.
fn reap(
    mut child: std::process::Child,
    killed: Result<(), rustix::io::Errno>,
    read_error: anyhow::Error,
) -> anyhow::Error {
    let left = killed
        .err()
        .filter(|error| *error != rustix::io::Errno::SRCH);
    // Waiting on a child that could not be stopped would hang.
    let reaped = (left.is_none() || child.kill().is_ok()).then(|| child.wait());
    if let Some(Err(error)) = reaped {
        return anyhow::Error::from(error).context("reap git credential fill");
    }
    match left {
        Some(error) => {
            read_error.context(format!("stop git credential helper process group: {error}"))
        }
        None => read_error,
    }
}

fn fill_git_credential(mut command: Command, input: &[u8], timeout: Duration) -> Result<Vec<u8>> {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    use rustix::io::Errno;
    use rustix::process::{kill_process_group, Pid, Signal};

    let started = Instant::now();
    let remaining = || {
        timeout
            .checked_sub(started.elapsed())
            .filter(|duration| !duration.is_zero())
            .with_context(|| format!("git credential fill timed out after {timeout:?}"))
    };
    // Git invokes the configured helper as a child. Put both in a private group
    // so a stalled helper cannot outlive the command or keep its pipe open.
    let mut child = command.process_group(0).spawn()?;
    let result = (|| -> Result<_> {
        child
            .stdin
            .take()
            .context("git credential stdin")?
            .write_all(input)?;
        let mut stdout = child.stdout.take().context("git credential stdout")?;
        let mut output = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let duration = Timespec::try_from(remaining()?)?;
            let mut descriptors = [PollFd::new(&stdout, PollFlags::IN)];
            let ready = poll(&mut descriptors, Some(&duration));
            if matches!(ready, Ok(0) | Err(Errno::INTR)) {
                continue;
            }
            ready?;

            let read = stdout.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            output.extend_from_slice(&buffer[..read]);
        }

        loop {
            let duration = remaining()?;
            if let Some(status) = child.try_wait()? {
                return Ok((status, output));
            }
            std::thread::sleep(duration.min(Duration::from_millis(10)));
        }
    })();

    let (status, output) = match result {
        Ok(completed) => completed,
        Err(read_error) => {
            // Keep Git unreaped until we signal its group, so the group ID
            // cannot be reused while we're stopping the helper.
            let killed = kill_process_group(Pid::from_child(&child), Signal::KILL);
            return Err(reap(child, killed, read_error));
        }
    };
    ensure!(status.success(), "git credential fill failed");
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read_synthetic_git_credential(
        helper: &str,
        helper_env: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<(String, i64, Option<String>)> {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("gitconfig");
        std::fs::write(&config, "").unwrap();
        let git_dir = dir.path().join("absent");
        let mut env = vec![
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", config.to_str().unwrap()),
            ("GIT_DIR", git_dir.to_str().unwrap()),
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "credential.helper"),
            ("GIT_CONFIG_VALUE_0", ""),
            ("GIT_CONFIG_KEY_1", "credential.helper"),
            ("GIT_CONFIG_VALUE_1", helper),
        ];
        env.extend_from_slice(helper_env);
        read_git_credential("https://forge.invalid", &env, false, timeout)
    }

    /// A helper whose answer is not text names the missing credential, never
    /// the bytes it answered.
    #[test]
    fn a_helper_answer_that_is_not_text_is_no_credential() {
        let helper = r"!printf 'username=sample\npassword=\377\n'";
        let answered = read_synthetic_git_credential(helper, &[], Duration::from_secs(10));
        let error = format!("{:#}", answered.unwrap_err());
        assert!(
            error.starts_with("no usable Forgejo credential for forge.invalid"),
            "{error}"
        );
    }

    #[test]
    fn stalled_git_credential_helper_times_out_without_leaking_output() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("helper-pids");
        let helper = r#"!f() {
            sleep 20 &
            printf '%s\n' "$$" "$!" > "$SYNTHETIC_HELPER_PIDS"
            echo synthetic-refresh-secret >&2
            wait
        }; f"#;
        let started = Instant::now();
        let error = read_synthetic_git_credential(
            helper,
            &[("SYNTHETIC_HELPER_PIDS", pid_file.to_str().unwrap())],
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(10));
        let diagnostic = format!("{error:#}");
        assert!(diagnostic.contains("timed out"), "{diagnostic}");
        assert!(diagnostic.contains("forge.invalid"), "{diagnostic}");
        assert!(diagnostic.contains("navigator-release"), "{diagnostic}");
        assert!(!diagnostic.contains("synthetic-refresh-secret"));

        let pids = std::fs::read_to_string(pid_file).unwrap();
        assert_eq!(pids.lines().count(), 2);
        let stopped = |pid: &str| {
            let status = Command::new("ps")
                .args(["-o", "state=", "-p", pid])
                .output()
                .unwrap();
            let state = String::from_utf8(status.stdout).unwrap();
            // An orphan can briefly appear as a zombie while its new parent reaps it.
            state.trim().is_empty() || state.trim_start().starts_with('Z')
        };
        let reaped = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            pids.lines().all(stopped)
        });
        assert!(reaped, "credential helper or its child is still running");
    }

    /// A group the system will not signal is named, and Git itself still ends.
    #[test]
    fn a_helper_group_that_cannot_be_signalled_is_reported() {
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let started = Instant::now();
        let refused = Err(rustix::io::Errno::PERM);
        let error = reap(child, refused, anyhow::anyhow!("timed out"));
        assert!(error.to_string().starts_with("stop git credential helper"));
        assert_eq!(error.root_cause().to_string(), "timed out");
        assert!(started.elapsed() < Duration::from_secs(20));

        // A child something else already waited for has no status left to read.
        let child = Command::new("true").spawn().unwrap();
        let pid = rustix::process::Pid::from_child(&child);
        rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::empty()).unwrap();
        let error = reap(child, Ok(()), anyhow::anyhow!("timed out"));
        assert_eq!(error.to_string(), "reap git credential fill");
    }

    /// Git that ends before it reads the whole credential is an error.
    #[test]
    fn a_credential_git_stops_reading_is_not_approved() {
        let dir = tempfile::tempdir().unwrap();
        crate::media_transcribe::tests::fake_tool(dir.path(), "git", "exit 0");
        let env = [("PATH", dir.path().to_str().unwrap())];
        // Larger than any pipe holds, so the write outlives the reader.
        let password = "x".repeat(4 << 20);
        let origin = "https://forge.invalid";
        let approved = approve_git_credential(origin, "synthetic", &password, 1, &env);
        let error = approved.unwrap_err();
        let error = error.downcast_ref::<std::io::Error>().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn git_credential_reads_accept_both_standing_and_expiring_tokens() {
        let helper = r#"!f() {
            printf '%s\n' 'username=synthetic-operator' 'password=synthetic-token'
            if [ -n "$SYNTHETIC_CREDENTIAL_EXPIRY" ]; then
                printf 'password_expiry_utc=%s\n' "$SYNTHETIC_CREDENTIAL_EXPIRY"
            fi
        }; f"#;
        let expiry = chrono::Utc::now().timestamp() + 600;
        for (synthetic_expiry, expected_expiry) in
            [(String::new(), i64::MAX), (expiry.to_string(), expiry)]
        {
            let credential = read_synthetic_git_credential(
                helper,
                &[("SYNTHETIC_CREDENTIAL_EXPIRY", &synthetic_expiry)],
                Duration::from_secs(5),
            )
            .unwrap();
            assert_eq!(
                credential,
                (
                    "synthetic-token".to_owned(),
                    expected_expiry,
                    Some("synthetic-operator".to_owned()),
                )
            );
        }
    }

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

    #[test]
    fn an_approved_credential_is_read_back_from_the_isolated_store() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("gitconfig");
        let store = dir.path().join("credentials");
        std::fs::write(&config, "").unwrap();
        let git_dir = dir.path().join("absent");
        let helper = format!("store --file={}", store.display());
        let env = [
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", config.to_str().unwrap()),
            ("GIT_DIR", git_dir.to_str().unwrap()),
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "credential.helper"),
            ("GIT_CONFIG_VALUE_0", ""),
            ("GIT_CONFIG_KEY_1", "credential.helper"),
            ("GIT_CONFIG_VALUE_1", helper.as_str()),
        ];
        for origin in ["https://forge.invalid:3443", "https://forge.invalid"] {
            approved_and_read_back(origin, &env);
        }
        let token = uuid::Uuid::new_v4().to_string();
        let expires = chrono::Utc::now().timestamp() + 600;
        assert!(approve_git_credential("ftp://forge.invalid", "u", &token, expires, &env).is_err());
        assert!(std::fs::read_to_string(&store)
            .unwrap()
            .contains("forge.invalid"));
    }

    fn approved_and_read_back(origin: &str, env: &[(&str, &str)]) {
        let expires = chrono::Utc::now().timestamp() + 600;
        let token = uuid::Uuid::new_v4().to_string();
        approve_git_credential(origin, "synthetic-operator", &token, expires, env).unwrap();
        assert_eq!(git_credential_token(origin, env).unwrap(), token);
    }

    #[test]
    fn supplied_and_constructed_credentials_name_their_source() {
        assert_eq!(Credential::from("abc").read().unwrap(), "abc");
        assert_eq!(Credential::from(String::from("def")).read().unwrap(), "def");
        assert!(matches!(
            Credential::operator("https://forge.invalid"),
            Credential::Git(origin) if origin == "https://forge.invalid"
        ));
        assert!(matches!(
            Credential::workload(),
            Credential::Projected(path) if path.ends_with("forgejo-identity/token")
        ));
    }
}
