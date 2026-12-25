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
use futures::{future::BoxFuture, FutureExt as _};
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
    let workstation = Workstation {
        interactive: io::stdin().is_terminal(),
        sign_in: &site_sign_in,
        cached: &cached_expiry,
        store: &store_minted,
    };
    run_on(&workstation, host, extra).await
}

/// What the exchange reaches on the operator's machine: the terminal, the
/// browser sign-in, and git's credential helper.
struct Workstation<'a> {
    interactive: bool,
    sign_in: &'a (dyn Fn(&str) -> BoxFuture<'_, Result<String>> + Sync),
    cached: &'a (dyn Fn(&str) -> Option<i64> + Sync),
    store: &'a (dyn Fn(&str, &str, &str, i64) -> Result<()> + Sync),
}

fn site_sign_in(base: &str) -> BoxFuture<'_, Result<String>> {
    async move { login::login_inner(base, false, &mut io::stderr()).await }.boxed()
}

fn cached_expiry(host: &str) -> Option<i64> {
    cached_git_credential(host).ok().map(|(_, expires)| expires)
}

fn store_minted(host: &str, username: &str, password: &str, expires_at: i64) -> Result<()> {
    approve_git_credential(host, username, password, expires_at, &[])
}

async fn run_on(workstation: &Workstation<'_>, host: Option<&str>, extra: &[String]) -> Result<()> {
    let now = chrono::Utc::now().timestamp();
    let creds = credentials::load(&credentials::default_credentials_path())?;
    let base = login::resolve_base(host, &creds)?;
    if exchange_session_needed(creds.get(&base), now) {
        if !workstation.interactive {
            bail!(
                "no current Navigator session for {base}: run `navigator site login --host {base}`"
            );
        }
        (workstation.sign_in)(&base).await?;
    }
    // The one interactive sign-in is spent; the door mints the rest.
    let (site, session) = remote::resolve(host)?;
    let mut hosts = forge_hosts_from_checkout(&std::env::current_dir()?)?;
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
        workstation.cached,
        workstation.store,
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

/// The Forgejo origins the checkout's `origin` remote names.
fn forge_hosts_from_checkout(dir: &std::path::Path) -> Result<BTreeSet<String>> {
    let mut hosts = BTreeSet::new();
    if !dir.join(".git").exists()
        || !crate::projects::lifecycle::git_text(dir, &["remote"])?
            .lines()
            .any(|remote| remote == "origin")
    {
        return Ok(hosts);
    }
    let fetch = ["remote", "get-url", "--all", "origin"];
    let push = ["remote", "get-url", "--push", "--all", "origin"];
    for direction in [&fetch[..], &push] {
        let urls = crate::projects::lifecycle::git_text(dir, direction)?;
        hosts.extend(
            urls.lines()
                .filter_map(crate::projects::release_review::bump::forgejo_host),
        );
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
                ));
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
        let report = exchanged(&site.uri(), &hosts(), &cached, &store)
            .await
            .unwrap();

        let mut stored = stored.lock().unwrap().clone();
        // The exchange reads its own clock, which may have ticked past `now`.
        let expires = &mut stored[0].3;
        assert!((now + 600..=now + 602).contains(expires), "{expires}");
        *expires = now + 600;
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
        let (stored, store) = recording_store();
        let error = exchanged(&site.uri(), &hosts, &|_| None, &store)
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
        let report = exchanged(&site.uri(), &hosts, &|_| None, &store)
            .await
            .unwrap();
        assert_eq!(report.len(), 1);
        assert_eq!(stored.lock().unwrap().len(), 1);
    }

    /// Every test drives the exchange through one lookup and one store type.
    async fn exchanged(
        site: &str,
        hosts: &BTreeSet<String>,
        cached: &dyn Fn(&str) -> Option<i64>,
        store: &dyn Fn(&str, &str, &str, i64) -> Result<()>,
    ) -> Result<Vec<String>> {
        exchange(site, "test-token", hosts, cached, store).await
    }

    type Recorded = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    fn recording_store() -> (Recorded, impl Fn(&str, &str, &str, i64) -> Result<()>) {
        let stored = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let store = {
            let stored = stored.clone();
            move |host: &str, _: &str, _: &str, _: i64| {
                stored.lock().unwrap().push(host.to_owned());
                Ok(())
            }
        };
        (stored, store)
    }

    async fn door_answers(site: &MockServer, response: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path(GIT_CREDENTIAL_PATH))
            .respond_with(response)
            .mount(site)
            .await;
    }

    async fn exchange_error(site: &str) -> String {
        let (stored, store) = recording_store();
        let hosts = BTreeSet::from([FORGE_A.to_owned()]);
        let error = exchanged(site, &hosts, &|_| None, &store)
            .await
            .unwrap_err();
        assert!(stored.lock().unwrap().is_empty(), "nothing is stored");
        format!("{error:#}")
    }

    /// An answer that names no forge login or no credential is a terminal
    /// refusal: the door answered, and retrying would mint the same gap.
    #[tokio::test]
    async fn a_mint_without_a_login_or_credential_is_refused_without_retry() {
        for (body, reason) in [
            (
                json!({ "password": "x", "ttl_seconds": 600 }),
                "no forge login",
            ),
            (
                json!({ "login": "synthetic-lawyer", "password": " ", "ttl_seconds": 600 }),
                "no credential",
            ),
        ] {
            let site = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path(GIT_CREDENTIAL_PATH))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&site)
                .await;
            let error = exchange_error(&site.uri()).await;
            assert!(error.contains(reason), "{error}");
        }
    }

    /// A session no request can carry is refused without a retry.
    #[tokio::test]
    async fn a_session_no_header_can_hold_is_a_terminal_failure() {
        let client = reqwest::Client::new();
        let minted = mint_once(&client, "http://127.0.0.1:1", "two\nlines", "forge.test").await;
        assert!(matches!(minted, remote::AttemptOutcome::Terminal(_)));
    }

    /// An unusable lifetime or an unreadable body is transient: the mint is
    /// retried every attempt and then reports the last failure.
    #[tokio::test]
    async fn transient_mint_failures_exhaust_the_retries_with_the_last_reason() {
        let site = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(GIT_CREDENTIAL_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "login": "synthetic-lawyer",
                "password": "x",
                "ttl_seconds": 0,
            })))
            .expect(u64::from(MINT_ATTEMPTS))
            .mount(&site)
            .await;
        let error = exchange_error(&site.uri()).await;
        assert!(error.contains("no usable lifetime"), "{error}");

        let site = MockServer::start().await;
        door_answers(
            &site,
            ResponseTemplate::new(200).set_body_string("not json"),
        )
        .await;
        let error = exchange_error(&site.uri()).await;
        assert!(error.contains("unreadable response"), "{error}");
    }

    /// A site that never answers is retried as transient and then named.
    #[tokio::test]
    async fn an_unreachable_site_is_retried_then_reported() {
        // Port 1 is never a listening service here; a freed mock-server port
        // could be reused by a parallel test.
        let uri = "http://127.0.0.1:1";
        let error = exchange_error(uri).await;
        assert!(error.contains(GIT_CREDENTIAL_PATH), "{error}");
    }

    /// A cached credential inside the push reserve is spent and replaced, and
    /// a failed store names the git credential helper step.
    #[tokio::test]
    async fn an_expiring_cached_credential_is_replaced_and_a_store_failure_is_named() {
        let site = MockServer::start().await;
        mount_door(&site, FORGE_A, &minted_password(&site)).await;
        let hosts = BTreeSet::from([FORGE_A.to_owned()]);
        let now = chrono::Utc::now().timestamp();
        let (stored, store) = recording_store();
        let report = exchanged(&site.uri(), &hosts, &|_| Some(now + 60), &store)
            .await
            .unwrap();
        assert_eq!(*stored.lock().unwrap(), [FORGE_A.to_owned()]);
        assert!(
            report[0].contains("push-ready for 600 seconds"),
            "{report:?}"
        );

        let site = MockServer::start().await;
        mount_door(&site, FORGE_A, &minted_password(&site)).await;
        let error = exchanged(&site.uri(), &hosts, &|_| None, &|_, _, _, _| {
            Err(anyhow!("helper refused"))
        })
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("git credential approve"),
            "{error:#}"
        );
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// The checkout's `origin` fetch and push URLs both name forge hosts; a
    /// directory that is not a checkout, or one without `origin`, names none.
    #[test]
    fn checkout_origin_fetch_and_push_urls_name_the_forge_hosts() {
        let dir = tempfile::tempdir().unwrap();
        assert!(forge_hosts_from_checkout(dir.path()).unwrap().is_empty());
        git(dir.path(), &["init", "--quiet"]);
        assert!(forge_hosts_from_checkout(dir.path()).unwrap().is_empty());
        git(
            dir.path(),
            &[
                "remote",
                "add",
                "upstream",
                "https://forge-c.example.test/org/repo.git",
            ],
        );
        assert!(forge_hosts_from_checkout(dir.path()).unwrap().is_empty());
        git(
            dir.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://forge-a.example.test/org/repo.git",
            ],
        );
        git(
            dir.path(),
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                "git@forge-b.example.test:org/repo.git",
            ],
        );
        assert_eq!(forge_hosts_from_checkout(dir.path()).unwrap(), hosts());
    }

    fn stored_session(
        base: &str,
        expires_at: i64,
    ) -> (crate::test_paths::Override, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("navigator.json");
        let mut creds = credentials::Credentials::default();
        creds.set(
            base,
            credentials::HostCredential {
                token: "test-token".into(),
                person_email: None,
                role: None,
                expires_at,
            },
        );
        credentials::save(&path, &creds).unwrap();
        (
            crate::test_paths::Override::new(&crate::test_paths::CREDENTIALS, path),
            dir,
        )
    }

    /// `navigator forgejo login` outside a checkout with no `--forge` names
    /// the remedy; without a current session and no terminal it names the
    /// sign-in instead of opening a browser.
    #[tokio::test]
    async fn login_needs_a_session_and_at_least_one_forge_origin() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::login_needs_a_session_and_at_least_one_forge_origin"
        )) {
            return;
        }
        let base = "https://site.example.test";
        let outside = tempfile::tempdir().unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(outside.path()).unwrap();
        let far = chrono::Utc::now().timestamp() + 3600;
        let result = {
            let _session = stored_session(base, far);
            run(Some(base), &[]).await
        };
        let expired = {
            let _session = stored_session(base, 0);
            run(Some(base), &[]).await
        };
        std::env::set_current_dir(previous).unwrap();
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("no Forgejo origins to exchange"), "{error}");
        let error = format!("{:#}", expired.unwrap_err());
        assert!(error.contains("no current Navigator session"), "{error}");
        // The sign-in a terminal starts refuses a host that serves no Firm
        // before its browser step; an empty `PATH` holds no browser either way.
        std::env::set_var("PATH", outside.path());
        let brand = MockServer::start().await;
        let refused = super::site_sign_in(&brand.uri()).await.unwrap_err();
        assert!(refused.to_string().contains("your firm's URL"), "{refused}");
    }

    /// An expired session signs in once, through the terminal only; the
    /// exchange then mints for the named forge with the renewed session.
    #[tokio::test]
    async fn an_expired_session_signs_in_once_and_the_exchange_continues() {
        let site = MockServer::start().await;
        mount_door(&site, FORGE_A, &minted_password(&site)).await;
        let base = site.uri();
        let _session = stored_session(&base, 0);
        let signed_in = std::sync::atomic::AtomicUsize::new(0);
        let sign_in: &(dyn Fn(&str) -> BoxFuture<'_, Result<String>> + Sync) = &|base: &str| {
            signed_in.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut renewed = credentials::Credentials::default();
            renewed.set(
                base,
                credentials::HostCredential {
                    token: "renewed-token".into(),
                    person_email: None,
                    role: None,
                    expires_at: chrono::Utc::now().timestamp() + 3600,
                },
            );
            let saved = credentials::save(&credentials::default_credentials_path(), &renewed);
            async move { saved.map(|()| "signed in".to_owned()) }.boxed()
        };
        let (stored, store) = recording_store();
        let workstation = |interactive: bool| Workstation {
            interactive,
            sign_in,
            cached: &|_| None,
            store: &store,
        };
        let forges = [FORGE_A.to_owned()];
        let piped = run_on(&workstation(false), Some(&base), &forges).await;
        assert!(piped.unwrap_err().to_string().contains("site login"));
        assert_eq!(signed_in.load(std::sync::atomic::Ordering::SeqCst), 0);

        run_on(&workstation(true), Some(&base), &forges)
            .await
            .unwrap();
        assert_eq!(signed_in.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(*stored.lock().unwrap(), forges);
        let mint = &site.received_requests().await.unwrap()[0];
        assert_eq!(mint.headers["authorization"], "Bearer renewed-token");
    }

    #[test]
    fn a_host_that_is_no_forge_origin_has_no_cached_or_stored_credential() {
        let plain = "http://forge-a.example.test";
        assert!(cached_expiry(plain).is_none());
        let minted = uuid::Uuid::new_v4().to_string();
        assert!(store_minted(plain, "synthetic-lawyer", &minted, 1).is_err());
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
