//! Check the Navigator sessions a workspace command needs before it starts work.

use std::collections::BTreeSet;
use std::io::{self, IsTerminal};
use std::path::Path;

use anyhow::{bail, ensure, Result};

use crate::{credentials, login};

const MIN_REMAINING_SECONDS: i64 = 5 * 60;

pub(super) async fn check(root: &Path, extra_host: Option<&str>, dry_run: bool) -> Result<()> {
    match std::fs::symlink_metadata(root) {
        Ok(metadata) => ensure!(metadata.is_dir(), "workspace is not a directory"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let hosts = super::workspace_skills::checkouts(root)
        .into_iter()
        .filter_map(|checkout| checkout.host)
        .chain(extra_host.map(credentials::base_url))
        .collect();
    check_hosts(hosts, dry_run).await
}

/// Check the session for each of `hosts`, signing in again where a terminal allows.
pub(super) async fn check_hosts(hosts: BTreeSet<String>, dry_run: bool) -> Result<()> {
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
    renew(hosts.iter().map(String::as_str), |session, now| {
        session_issue(session, now).is_some()
    })
    .await?;
    let unresolved = needs_attention(&hosts)?;
    ensure!(
        unresolved.is_empty(),
        "Navigator sessions still need attention:\n{unresolved}"
    );
    Ok(())
}

/// Check fresh session state before each browser sign-in and wait for its callback.
pub(super) async fn renew<'a>(
    hosts: impl Iterator<Item = &'a str>,
    needs_login: impl Fn(Option<&credentials::HostCredential>, i64) -> bool,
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
