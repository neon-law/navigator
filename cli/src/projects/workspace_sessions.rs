//! Check the Navigator sessions a workspace command needs before it starts work.

use std::collections::BTreeSet;
use std::io::{self, IsTerminal};
use std::path::Path;

use anyhow::{bail, ensure, Result};

use crate::{credentials, login};

const MIN_REMAINING_SECONDS: i64 = 5 * 60;

/// A workspace that does not exist yet is created later; anything else must be a directory.
fn require_directory(root: &Path) -> Result<()> {
    match std::fs::symlink_metadata(root) {
        Ok(metadata) => ensure!(metadata.is_dir(), "workspace is not a directory"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub(super) async fn check<'a>(
    root: &Path,
    extra_hosts: impl IntoIterator<Item = &'a str>,
    dry_run: bool,
) -> Result<()> {
    require_directory(root)?;
    let hosts: BTreeSet<_> = super::workspace_skills::checkouts(root)
        .into_iter()
        .filter_map(|checkout| checkout.host)
        .chain(extra_hosts.into_iter().map(credentials::base_url))
        .collect();
    for host in &hosts {
        let authority = host
            .strip_prefix("https://")
            .or_else(|| host.strip_prefix("http://"));
        ensure!(
            authority.is_some_and(|value| {
                !value.is_empty()
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b".-:[]".contains(&byte))
            }),
            "invalid Navigator host {host:?}"
        );
    }

    let missing = needs_attention(&hosts)?;
    if missing.is_empty() {
        return Ok(());
    }
    if dry_run || !io::stdin().is_terminal() {
        bail!("Navigator sessions need attention:\n{missing}");
    }
    eprintln!("Renewing Navigator sessions. Run these commands if interrupted:\n{missing}");
    renew(
        hosts.iter().map(String::as_str).collect(),
        &|session, now| session_issue(session, now).is_some(),
    )
    .await?;
    let unresolved = needs_attention(&hosts)?;
    ensure!(
        unresolved.is_empty(),
        "Navigator sessions still need attention:\n{unresolved}"
    );
    Ok(())
}

/// Check fresh session state before each browser sign-in and wait for its callback.
pub(super) async fn renew(
    hosts: Vec<&str>,
    needs_login: &(dyn Fn(Option<&credentials::HostCredential>, i64) -> bool + Sync),
) -> Result<()> {
    for host in hosts {
        let sessions = credentials::load(&credentials::default_credentials_path())?;
        if !needs_login(sessions.get(host), chrono::Utc::now().timestamp()) {
            continue;
        }
        match login::login_inner(host, false, &mut io::stderr()).await {
            Ok(summary) => eprintln!("{summary}"),
            Err(error) => {
                eprintln!("Navigator sign-in for {host}: {error:#}");
                if error.is::<login::LoginCanceled>() {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn needs_attention(hosts: &BTreeSet<String>) -> Result<String> {
    let sessions = credentials::load(&credentials::default_credentials_path())?;
    let now = chrono::Utc::now().timestamp();
    let problems = hosts
        .iter()
        .filter_map(|host| {
            let reason = session_issue(sessions.get(host), now)?;
            let argument = if host.contains('[') {
                format!("'{host}'")
            } else {
                host.clone()
            };
            Some(format!(
                "  {host} ({reason}): navigator site login --host {argument}"
            ))
        })
        .collect::<Vec<_>>();
    Ok(problems.join("\n"))
}

fn session_issue(session: Option<&credentials::HostCredential>, now: i64) -> Option<&'static str> {
    let Some(session) = session.filter(|session| !session.token.is_empty()) else {
        return Some("no stored session");
    };
    match session.seconds_remaining(now) {
        ..=0 => Some("session expired"),
        1..=MIN_REMAINING_SECONDS => Some("session expires within five minutes"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    /// A host that takes no command-line sign-in is reported, and the next
    /// host is still tried.
    #[tokio::test]
    async fn a_refused_sign_in_does_not_stop_the_other_hosts() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_refused_sign_in_does_not_stop_the_other_hosts"
        )) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        // No opener is on the path, so a sign-in cannot reach a browser.
        std::env::set_var("PATH", home.path());
        let sessions = home.path().join("credentials.json");
        std::env::set_var("NAVIGATOR_CREDENTIALS_FILE", sessions);
        let first = wiremock::MockServer::start().await;
        let second = wiremock::MockServer::start().await;
        let hosts = [first.uri(), second.uri()];
        let hosts = hosts.iter().map(String::as_str).collect();
        super::renew(hosts, &|session, _| session.is_none())
            .await
            .unwrap();
        for host in [first, second] {
            assert!(!host.received_requests().await.unwrap().is_empty());
        }
    }
}
