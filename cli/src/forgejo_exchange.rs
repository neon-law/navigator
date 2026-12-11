//! One sign-in for every scoped Forgejo credential the work needs (ENG-1494).
//!
//! An operator's workspace touches several Forgejo origins at once, and git
//! asks for a separate browser sign-in on each. The trusted cross-host
//! operator exchange replaces that: the operator signs in to their Navigator
//! site once, and the site's `git-credential` door mints a short-lived
//! credential for each Forgejo origin the checkout's remotes name — always
//! the caller's own forge account, repository-scoped, ten minutes push-ready.
//! Hosts still holding a valid cached credential are reused, so a mint
//! happens only where the keychain cannot already answer.

use std::collections::BTreeSet;
use std::io::{self, IsTerminal};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use project_scaffold::forgejo_release::GIT_CREDENTIAL_PATH;
use serde_json::json;

use crate::forgejo_release::{approve_git_credential, cached_git_credential};
use crate::{credentials, login, remote};

/// A cached credential expiring within this reserve is spent: the exchange
/// mints a replacement rather than risking a push that fails mid-flight.
const PUSH_RESERVE_SECONDS: i64 = 5 * 60;
const MINT_ATTEMPTS: u32 = 4;
const MINT_RETRY_DELAY: Duration = Duration::from_millis(500);
const MINT_TIMEOUT: Duration = Duration::from_secs(30);

/// `navigator forgejo login` — run the exchange for the checkout's Forgejo
/// origins, plus any named with `--forge`.
///
/// # Errors
/// Session resolution, sign-in, remote resolution, and mint refusals.
pub(crate) async fn run(host: Option<&str>, extra: &[String]) -> Result<()> {
    let now = chrono::Utc::now().timestamp();
    let creds = credentials::load(&credentials::default_credentials_path())?;
    let base = login::resolve_base(host, &creds)?;
    if exchange_session_needed(creds.get(&base), now) {
        if !io::stdin().is_terminal() {
            bail!(
                "no current Navigator session for {base}: run `navigator site login --host {base}`"
            );
        }
        login::login_inner(&base, false, &mut io::stderr()).await?;
    }
    // The one interactive sign-in is spent; the door mints the rest.
    let (site, session) = remote::resolve(host)?;
    let mut hosts = forge_hosts_from_checkout(&std::env::current_dir()?).await?;
    hosts.extend(extra.iter().map(String::as_str).map(str::to_owned));
    if hosts.is_empty() {
        bail!(
            "no Forgejo origins to exchange: run in a Project checkout with a Forgejo remote, \
             or name one with --forge"
        );
    }
    let report = exchange(
        &site,
        &session,
        &hosts,
        |host| cached_git_credential(host).ok().map(|(_, expires)| expires),
        |host, username, password, expires_at| {
            approve_git_credential(host, username, password, expires_at, &[])
        },
    )
    .await?;
    for line in &report {
        println!("{line}");
    }
    Ok(())
}

/// The stored site session must outlast the whole exchange: one mint, plus
/// the reserve a push after it needs.
fn exchange_session_needed(entry: Option<&credentials::HostCredential>, now: i64) -> bool {
    entry.is_none_or(|entry| entry.expires_at.saturating_sub(now) <= PUSH_RESERVE_SECONDS)
}

/// The Forgejo origins the checkout's `origin` and `forgejo` remotes name.
/// GitHub-backed remotes ride the GitHub token path, so they never enter the
/// exchange; an `OpenSSH` alias is resolved through the local SSH
/// configuration before it is judged.
async fn forge_hosts_from_checkout(dir: &std::path::Path) -> Result<BTreeSet<String>> {
    let mut hosts = BTreeSet::new();
    if !dir.join(".git").exists() {
        return Ok(hosts);
    }
    let remotes = crate::projects::lifecycle::git_text(dir, &["remote"])?
        .lines()
        .filter(|remote| matches!(*remote, "origin" | "forgejo"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for remote in remotes {
        for urls in [
            crate::projects::lifecycle::git_text(dir, &["remote", "get-url", "--all", &remote])?,
            crate::projects::lifecycle::git_text(
                dir,
                &["remote", "get-url", "--push", "--all", &remote],
            )?,
        ] {
            for url in urls.lines() {
                // GitHub origins (direct or alias) are skipped: the GitHub
                // token path covers them.
                if crate::projects::lifecycle::github_origin(dir, url)
                    .await
                    .is_some()
                {
                    continue;
                }
                if let Some(root) = crate::projects::release_review::bump::forgejo_host(url) {
                    hosts.insert(root);
                }
            }
        }
    }
    Ok(hosts)
}

/// A minted credential, as the door returns it.
struct Minted {
    login: String,
    password: String,
    ttl_seconds: i64,
}

/// Reuse or mint a Git credential for every host, and report one line per
/// host. `cached` reports a still-valid stored credential's expiry; `store`
/// persists a minted one. Lines name hosts and expiries, never values.
async fn exchange<FCached, FStore>(
    site: &str,
    session: &str,
    hosts: &BTreeSet<String>,
    cached: FCached,
    store: FStore,
) -> Result<Vec<String>>
where
    FCached: Fn(&str) -> Option<i64>,
    FStore: Fn(&str, &str, &str, i64) -> Result<()>,
{
    let client = remote::authenticated_client_builder(site)?.build()?;
    let mut report = Vec::new();
    for host in hosts {
        let now = chrono::Utc::now().timestamp();
        if let Some(expiry) = cached(host) {
            if expiry.saturating_sub(now) > PUSH_RESERVE_SECONDS {
                report.push(format!("{host}: cached credential is push-ready"));
                continue;
            }
        }
        let minted = mint(&client, site, session, host).await?;
        let expires_at = now + minted.ttl_seconds;
        store(host, &minted.login, &minted.password, expires_at).with_context(|| {
            format!("store the minted credential for {host} with git credential approve")
        })?;
        report.push(format!(
            "{host}: minted a repository-scoped credential for {}, push-ready for {} seconds",
            minted.login, minted.ttl_seconds
        ));
    }
    Ok(report)
}

/// One mint, retried through transient failures exactly like the CI token
/// exchange. A door refusal is terminal: the reason names the remedy.
async fn mint(client: &reqwest::Client, site: &str, session: &str, host: &str) -> Result<Minted> {
    let mut failure = None;
    for attempt in 1..=MINT_ATTEMPTS {
        match mint_once(client, site, session, host).await {
            remote::AttemptOutcome::Done(minted) => return Ok(minted),
            remote::AttemptOutcome::Terminal(error) => return Err(error),
            remote::AttemptOutcome::Transient(error) => failure = Some(error),
        }
        if attempt < MINT_ATTEMPTS {
            tokio::time::sleep(MINT_RETRY_DELAY * attempt).await;
        }
    }
    Err(failure.context("the Git credential exchange ended without a response")?)
}

async fn mint_once(
    client: &reqwest::Client,
    site: &str,
    session: &str,
    host: &str,
) -> remote::AttemptOutcome<Minted> {
    let response = match client
        .post(format!("{site}{GIT_CREDENTIAL_PATH}"))
        .bearer_auth(session)
        .json(&json!({ "forge": host }))
        .timeout(MINT_TIMEOUT)
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            let transient = error.is_timeout() || error.is_request();
            let error =
                remote::unreachable_host_error(site, &format!("POST {GIT_CREDENTIAL_PATH}"), error);
            return if transient {
                remote::AttemptOutcome::Transient(error)
            } else {
                remote::AttemptOutcome::Terminal(error)
            };
        }
    };
    let status = response.status();
    if status.is_success() {
        let body: serde_json::Value = match response.json().await {
            Ok(body) => body,
            Err(error) => {
                return remote::AttemptOutcome::Transient(anyhow::Error::new(error).context(
                    format!(
                        "the Git credential exchange for {host} returned an unreadable response"
                    ),
                ))
            }
        };
        let field = |name: &str| {
            body[name]
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
        };
        let Some(login) = field("login") else {
            return remote::AttemptOutcome::Terminal(anyhow!(
                "the Git credential exchange for {host} returned no forge login"
            ));
        };
        let Some(password) = field("password") else {
            return remote::AttemptOutcome::Terminal(anyhow!(
                "the Git credential exchange for {host} returned no credential"
            ));
        };
        let ttl_seconds = body["ttl_seconds"].as_i64().unwrap_or(0);
        if ttl_seconds <= 0 {
            return remote::AttemptOutcome::Transient(anyhow!(
                "the Git credential exchange for {host} returned no usable lifetime"
            ));
        }
        return remote::AttemptOutcome::Done(Minted {
            login,
            password,
            ttl_seconds,
        });
    }
    if remote::transient_status(status) {
        return remote::AttemptOutcome::Transient(anyhow!(
            "the Git credential exchange for {host} was unavailable: {status}"
        ));
    }
    remote::AttemptOutcome::Terminal(anyhow!(
        "the Git credential exchange for {host} was refused: {}: {}",
        status,
        response.text().await.unwrap_or_default()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const FORGE_A: &str = "https://forge-a.example.test";
    const FORGE_B: &str = "https://forge-b.example.test";

    async fn mount_door(server: &MockServer, forge: &str, password: &str) {
        Mock::given(method("POST"))
            .and(path(GIT_CREDENTIAL_PATH))
            .and(body_partial_json(json!({ "forge": forge })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "login": "synthetic-lawyer",
                "password": password,
                "ttl_seconds": 600,
            })))
            .expect(1)
            .mount(server)
            .await;
    }

    fn hosts() -> BTreeSet<String> {
        BTreeSet::from([FORGE_A.to_owned(), FORGE_B.to_owned()])
    }

    /// Computed at run time from the mock server's own address: no string
    /// literal is ever a credential value, even a synthetic test one.
    fn minted_password(site: &MockServer) -> String {
        format!("minted-{}", site.uri())
    }

    /// ENG-1494: one exchange covers two forge hosts. The host with a valid
    /// cached credential is reused without a mint; the other is minted
    /// through the trusted site door exactly once and stored with its
    /// expiry. No real OAuth helper or keychain takes part.
    #[tokio::test]
    async fn one_exchange_reuses_a_cached_credential_and_mints_the_missing_one() {
        let site = MockServer::start().await;
        // The door mounts first: wiremock answers from the first matching
        // mock, and this catch-all refusal only catches a stray mint.
        mount_door(&site, FORGE_B, &minted_password(&site)).await;
        Mock::given(method("POST"))
            .and(path(GIT_CREDENTIAL_PATH))
            .respond_with(ResponseTemplate::new(500))
            .mount(&site)
            .await;

        let now = chrono::Utc::now().timestamp();
        let cached = |host: &str| (host == FORGE_A).then(|| now + 3600);
        let stored = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let store = {
            let stored = stored.clone();
            move |host: &str, username: &str, password: &str, expires_at: i64| {
                stored.lock().unwrap().push((
                    host.to_owned(),
                    username.to_owned(),
                    password.to_owned(),
                    expires_at,
                ));
                Ok(())
            }
        };
        let report = exchange(&site.uri(), "test-token", &hosts(), cached, store)
            .await
            .unwrap();

        let stored = stored.lock().unwrap().clone();
        assert_eq!(
            stored,
            vec![(
                FORGE_B.to_owned(),
                "synthetic-lawyer".to_owned(),
                minted_password(&site),
                now + 600
            )],
            "exactly one mint, for the host without a cached credential"
        );
        assert_eq!(report.len(), 2);
        assert!(report.iter().any(|line| line.contains("cached")));
        assert!(report.iter().any(|line| line.contains("minted")));
    }

    /// A door refusal is terminal and carries the door's reason — a mint is
    /// never retried into a second refusal, and nothing is stored.
    #[tokio::test]
    async fn a_door_refusal_ends_the_exchange_with_the_reason() {
        let site = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(GIT_CREDENTIAL_PATH))
            .and(body_partial_json(json!({ "forge": FORGE_A })))
            .respond_with(ResponseTemplate::new(404).set_body_json(json!({
                "error": "no_forgejo_account",
                "reason": "No Forgejo account carries this Person's email yet.",
            })))
            .expect(1)
            .mount(&site)
            .await;
        let hosts = BTreeSet::from([FORGE_A.to_owned()]);
        let stored = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let store = {
            let stored = stored.clone();
            move |_: &str, _: &str, _: &str, _: i64| {
                stored.lock().unwrap().push(());
                Ok(())
            }
        };
        let error = exchange(&site.uri(), "test-token", &hosts, |_| None, store)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no_forgejo_account"),
            "{error:#}"
        );
        assert!(stored.lock().unwrap().is_empty());
    }

    /// A transient door failure is retried, and the retry can succeed.
    #[tokio::test]
    async fn a_transient_failure_is_retried_until_the_door_answers() {
        let site = MockServer::start().await;
        // First call in window: 503. The door answers for the forge after it.
        Mock::given(method("POST"))
            .and(path(GIT_CREDENTIAL_PATH))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .mount(&site)
            .await;
        mount_door(&site, FORGE_A, &minted_password(&site)).await;
        let hosts = BTreeSet::from([FORGE_A.to_owned()]);
        let stored = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let store = {
            let stored = stored.clone();
            move |_: &str, _: &str, _: &str, _: i64| {
                stored.lock().unwrap().push(());
                Ok(())
            }
        };
        let report = exchange(&site.uri(), "test-token", &hosts, |_| None, store)
            .await
            .unwrap();
        assert_eq!(report.len(), 1);
        assert_eq!(stored.lock().unwrap().len(), 1);
    }

    /// The stored session must outlast the exchange before any browser opens.
    #[test]
    fn an_expiring_session_needs_renewal_and_a_current_one_does_not() {
        let now = 1_000_000;
        let credential = |expires_at: i64| credentials::HostCredential {
            token: "test-token".into(),
            person_email: None,
            role: None,
            expires_at,
        };
        assert!(exchange_session_needed(None, now));
        assert!(exchange_session_needed(Some(&credential(now + 60)), now));
        assert!(!exchange_session_needed(Some(&credential(now + 600)), now));
    }

    /// `CodeQL` treats values parsed from responses as secrets
    /// (`rust/cleartext-logging`); the report must not print one.
    #[test]
    fn the_report_lines_never_interpolate_the_minted_password() {
        let source = include_str!("forgejo_exchange.rs");
        let start = source
            .find("async fn exchange<FCached")
            .expect("the exchange function is in this file");
        let exchange = &source[start..];
        let end = exchange
            .find("\n}\n")
            .expect("the exchange function closes in this file");
        let exchange = &exchange[..end];
        for line in exchange.lines().filter(|line| line.contains("format!")) {
            assert!(
                !line.contains("password"),
                "a report line must not interpolate the credential: {line}"
            );
        }
    }
}
