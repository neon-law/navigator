//! `navigator site login` — the browser-loopback OAuth
//! that lands a short-lived (1h) bearer token on disk, after which the
//! CLI drives the firm's matter flow against the live site.
//!
//! Mirrors `gcloud`: `login` opens a one-shot loopback
//! listener, sends the browser to `/auth/cli/start`, and receives the
//! minted token back on the loopback. The token is the SAME signed
//! `SessionData` blob the browser cookie carries — the server resolves it
//! back via `portal::auth::inject_bearer_session`. We never build a parallel
//! auth system, and the token never touches argv, env, or the logs.

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, ensure, Context, Result};
use model::persons::Role;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::credentials::{
    self, base_url, default_credentials_path, humanize_remaining, HostCredential,
};
use crate::palette;

/// Identity echoed by `GET /auth/cli/whoami`.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct WhoAmI {
    #[serde(default)]
    pub(crate) email: Option<String>,
    role: String,
    exp: i64,
}

impl WhoAmI {
    pub(crate) fn label(&self) -> String {
        identity_label(self.email.as_deref(), Some(&self.role))
    }
}

fn identity_label(email: Option<&str>, role: Option<&str>) -> String {
    format!(
        "{} ({})",
        email.unwrap_or("unknown account"),
        role.unwrap_or("unknown role"),
    )
}

fn requires_identity_confirmation(previous: &HostCredential, next: &WhoAmI) -> bool {
    let account_changed = previous.person_email.as_deref().is_some_and(|stored| {
        !next
            .email
            .as_deref()
            .is_some_and(|verified| stored.eq_ignore_ascii_case(verified))
    });
    let previous_role = previous.role.as_deref().and_then(Role::parse);
    let role_reduced = Role::parse(&next.role).is_none_or(|verified| {
        // Credentials without stored role metadata can still renew a lawyer session.
        previous_role.map_or(!verified.is_lawyer_tier(), |stored| {
            verified.authority_rank() < stored.authority_rank()
        })
    });
    account_changed || role_reduced
}

/// `navigator site login --host <h>` — run the loopback browser flow and
/// persist the resulting token, host-keyed, at `0o600`.
pub async fn run_login(host: &str, no_browser: bool) -> ExitCode {
    match login(host, no_browser, &mut io::stdout(), true).await {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("navigator site login: {e:#}");
            ExitCode::from(2)
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct LoginCanceled(&'static str);

pub(crate) async fn login_inner(
    host: &str,
    no_browser: bool,
    progress: &mut (dyn Write + Send),
) -> Result<String> {
    login(host, no_browser, progress, false).await
}

async fn login(
    host: &str,
    no_browser: bool,
    progress: &mut (dyn Write + Send),
    interactive_change: bool,
) -> Result<String> {
    // A host with its own session is its own serving host.
    let creds = credentials::load(&credentials::default_credentials_path()).unwrap_or_default();
    if creds.get(&credentials::origin(host)).is_none() {
        crate::serving_host::learn([host]).await;
    }
    let base = base_url(host);
    ensure_firm_host(&base).await?;

    // Bind the loopback FIRST so we know which port to send the browser
    // back to. Port 0 → the OS picks a free port.
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("bind loopback listener")?;
    let port = listener.local_addr().context("read loopback port")?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/cb");
    let state = random_state();
    let start_url = build_start_url(&base, &redirect_uri, &state);

    let opening = palette::dim("Opening your browser to sign in…");
    writeln!(progress, "{opening}")?;
    writeln!(progress)?;
    writeln!(progress, "    {}", palette::highlight(&start_url))?;
    writeln!(progress)?;
    let waiting = format!("Waiting for the redirect on {redirect_uri} (Ctrl-C to cancel)…");
    writeln!(progress, "{}", palette::dim(waiting))?;
    progress.flush()?;
    if !no_browser {
        open_in_browser(&start_url);
    }

    let token = wait_for_token(listener, &state, &base).await?;

    // Verify the token actually works AND learn the identity + expiry in
    // one call. Only after this succeeds do we touch the credential file,
    // so `login` is atomic — a bad token never lands on disk.
    let who = fetch_whoami(&base, &token).await?;

    let path = default_credentials_path();
    let mut creds = credentials::load(&path)?;
    writeln!(progress, "Verified account for {base}: {}", who.label())?;
    if let Some(previous) = creds
        .get(&base)
        .filter(|previous| requires_identity_confirmation(previous, &who))
    {
        confirm_replacement(&base, previous, progress, interactive_change).await?;

        let latest = credentials::load(&path)?;
        ensure!(
            latest
                .get(&base)
                .is_some_and(|session| session.token == previous.token),
            "the stored session changed during confirmation; sign in again to review it"
        );
        creds = latest;
    }
    creds.set(
        &base,
        HostCredential {
            token,
            person_email: who.email.clone(),
            role: Some(who.role.clone()),
            expires_at: who.exp,
        },
    );
    credentials::save(&path, &creds)?;

    let remaining = humanize_remaining(who.exp - now_secs());
    Ok(format!(
        "{} {} ({}) — token expires in {}",
        palette::dim(format!("logged in to {base} as")),
        palette::highlight(who.email.as_deref().unwrap_or("(unknown email)")),
        who.role,
        remaining,
    ))
}

async fn confirm_replacement(
    base: &str,
    previous: &HostCredential,
    progress: &mut (dyn Write + Send),
    interactive_change: bool,
) -> Result<()> {
    let stored = identity_label(previous.person_email.as_deref(), previous.role.as_deref());
    writeln!(progress, "Stored account: {stored}")?;
    progress.flush()?;
    if !interactive_change {
        return Err(LoginCanceled("account or role changed"))
            .with_context(|| format!("run `navigator site login --host {base}` to confirm"));
    }
    ensure!(
        io::stdin().is_terminal(),
        "account or role change requires an interactive terminal; the stored session is unchanged"
    );
    let question = "Replace the stored session? Type yes to continue: ";
    write!(progress, "{question}")?;
    progress.flush()?;
    let confirmed = tokio::task::spawn_blocking(|| {
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        Ok::<_, io::Error>(answer.trim().eq_ignore_ascii_case("yes"))
    })
    .await??;
    if !confirmed {
        return Err(
            LoginCanceled("account change declined; the stored session is unchanged").into(),
        );
    }
    Ok(())
}

/// `navigator site logout [--host <h>]` — drop the stored token for a host (or
/// the sole logged-in host). Local only; the stateless server token can't
/// be revoked, so this just forgets it.
#[must_use]
pub fn run_logout(host: Option<&str>) -> ExitCode {
    let path = default_credentials_path();
    let forgotten = credentials::load(&path).and_then(|mut creds| {
        let base = resolve_base(host, &creds)?;
        if creds.remove(&base).is_none() {
            return Ok(format!("no stored login for {base}"));
        }
        credentials::save(&path, &creds)?;
        Ok(format!("logged out of {base}"))
    });
    match forgotten {
        Ok(outcome) => {
            println!("{}", palette::dim(outcome));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("navigator site logout: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// `navigator site whoami [--host <h>]` — print the stored identity and expiry.
/// A current lawyer-tier session also resolves the Person, Firm, and Brand.
#[must_use]
pub fn run_whoami(host: Option<&str>) -> ExitCode {
    let path = default_credentials_path();
    let resolved = credentials::load(&path).and_then(|creds| {
        let base = resolve_base(host, &creds)
            .map_err(|e| anyhow!("{e:#} — checked {}", path.display()))?;
        Ok((creds, base))
    });
    let (creds, base) = match resolved {
        Ok(resolved) => resolved,
        Err(e) => {
            eprintln!("navigator site whoami: {e:#}");
            return ExitCode::from(2);
        }
    };
    let Some(cred) = creds.get(&base) else {
        eprintln!(
            "navigator site whoami: not logged in to {base} — checked {} — run `navigator site login --host …`",
            path.display()
        );
        return ExitCode::from(1);
    };
    let remaining = cred.seconds_remaining(now_secs());
    let email = cred.person_email.as_deref().unwrap_or("(unknown email)");
    let role = cred.role.as_deref().unwrap_or("(unknown role)");
    if remaining <= 0 {
        println!(
            "{} ({role}) — {} (run `navigator site login --host {base}`)",
            palette::highlight(email),
            palette::dim("token expired"),
        );
        return ExitCode::from(1);
    }
    println!(
        "{} ({role}) — expires in {}",
        palette::highlight(email),
        humanize_remaining(remaining),
    );
    if matches!(role, "lawyer" | "admin" | "owner") {
        match crate::counsel::run_lookup(crate::counsel::identity(&base, &cred.token)) {
            Ok(identity) => {
                println!("{} · {} · {}", identity.name, identity.firm, identity.brand);
                println!("Sign-in email: {}", identity.email);
                println!(
                    "Attorney email: {}",
                    identity.attorney_email.as_deref().unwrap_or("(none)")
                );
                println!(
                    "Booking Link: {}",
                    identity.booking_url.as_deref().unwrap_or("(none)")
                );
            }

            Err(error) => {
                eprintln!("navigator site whoami: Counsel identity unavailable: {error:#}");
            }
        }
    }
    ExitCode::SUCCESS
}

/// Resolve `--host` (normalized) or fall back to the sole logged-in host.
pub fn resolve_base(host: Option<&str>, creds: &credentials::Credentials) -> Result<String> {
    if let Some(h) = host {
        return Ok(base_url(h));
    }
    if let Some(sole) = creds.sole_host() {
        return Ok(sole.to_string());
    }
    if creds.hosts.is_empty() {
        Err(anyhow!(
            "no stored logins — run `navigator site login --host <host>` first"
        ))
    } else {
        Err(anyhow!(
            "multiple hosts are logged in; pass --host to choose one"
        ))
    }
}

/// Navigator sign-in answers only on the firm's host; a Brand's client site
/// answers `/auth/cli` with 404. Say so before opening a browser.
async fn ensure_firm_host(base: &str) -> Result<()> {
    // Only a definite 404 refuses; an unreachable host is the browser's to show.
    let Ok(response) = crate::remote::authenticated_client_builder(base)?
        .timeout(Duration::from_secs(30))
        .build()?
        .get(format!("{base}/auth/cli/whoami"))
        .send()
        .await
    else {
        return Ok(());
    };
    ensure!(
        response.status() != reqwest::StatusCode::NOT_FOUND,
        "{base} is not a firm's Navigator host; a Brand's site serves only its client pages. \
         Run `navigator site login --host <your firm's URL>`"
    );
    Ok(())
}

pub(crate) async fn fetch_whoami(base: &str, token: &str) -> Result<WhoAmI> {
    let resp = crate::remote::authenticated_client_builder(base)?
        .timeout(Duration::from_secs(30))
        .build()?
        .get(format!("{base}/auth/cli/whoami"))
        .bearer_auth(token)
        .send()
        .await
        .context("GET /auth/cli/whoami")?;
    let status = resp.status();
    if !status.is_success() {
        return Err(anyhow!(
            "whoami check failed: {status} (the minted token was not accepted)"
        ));
    }
    resp.json::<WhoAmI>()
        .await
        .context("parse /auth/cli/whoami response")
}

/// One-shot loopback listener that returns the `token` query parameter
/// from the first GET it sees, after verifying the echoed `state` matches
/// what we sent (CSRF / token-injection guard).
async fn wait_for_token(listener: TcpListener, expected_state: &str, base: &str) -> Result<String> {
    // 5-minute hard timeout so a user who closes the browser tab doesn't
    // leave `navigator site login` hanging forever.
    #[allow(clippy::duration_suboptimal_units)]
    let timeout = Duration::from_secs(5 * 60);
    let (socket, _) = tokio::time::timeout(timeout, listener.accept())
        .await
        .map_err(|_| LoginCanceled("timed out waiting for the browser redirect"))?
        .context("accept callback connection")?;
    handle_callback_socket(socket, expected_state, base, Duration::from_secs(10)).await
}

/// Render the tiny page the loopback callback hands back to the browser, in
/// the site's own chrome (theme tokens + the licensed GORP Serif face)
/// instead of an unstyled system-font note.
///
/// The listener serves exactly one response and closes the socket, so this
/// can't be a page on `web`'s own router — it has to carry its stylesheet
/// and font `src`s as *absolute* URLs against `base`, the host the browser
/// was just sent to sign in on, rather than the relative `/public/...`
/// paths a routed page uses (those would resolve against the loopback
/// listener itself, which serves nothing else).
fn callback_page_html(base: &str, title: &str, heading: &str, body_html: &str) -> String {
    let regular = format!("{base}/public/fonts/gorp-serif/GORPSerif-Regular.woff2");
    let bold = format!("{base}/public/fonts/gorp-serif/GORPSerif-Bold.woff2");
    let faces = views::assets::gorp_font_face_css(&regular, &bold);
    format!(
        "<!DOCTYPE html><html lang=\"en\"><head>\
         <meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta name=\"color-scheme\" content=\"light dark\">\
         <meta name=\"robots\" content=\"noindex\">\
         <title>{title}</title>\
         <link rel=\"stylesheet\" href=\"{base}/public/css/theme.css\">\
         <style>{faces}</style>\
         </head><body class=\"nav-theme\">\
         <main class=\"public-shell__main error-page\">\
         <h1>{heading}</h1>\
         {body_html}\
         </main></body></html>"
    )
}

/// Escape the handful of characters that would let an untrusted value (the
/// `error` query param a compromised or misbehaving identity provider could
/// echo back) break out of the HTML it is interpolated into.
fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

async fn handle_callback_socket(
    mut socket: tokio::net::TcpStream,
    expected_state: &str,
    base: &str,
    patience: Duration,
) -> Result<String> {
    let mut buf = [0u8; 8192];
    let n = tokio::time::timeout(patience, async {
        let mut used = 0;
        while used < buf.len() {
            let read = socket
                .read(&mut buf[used..])
                .await
                .context("read callback")?;
            if read == 0 {
                break;
            }
            used += read;
            if buf[..used].contains(&b'\n') {
                break;
            }
        }
        if used == buf.len() && !buf[..used].contains(&b'\n') {
            return Err(anyhow!("callback request line is too long"));
        }
        Ok(used)
    })
    .await
    .map_err(|_| anyhow!("timed out reading callback request"))??;
    let request = std::str::from_utf8(&buf[..n]).context("non-utf8 in callback request")?;
    let first_line = request
        .lines()
        .next()
        .ok_or_else(|| anyhow!("empty callback request"))?;
    let path_and_query = first_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow!("malformed request line: {first_line}"))?;
    let url = url::Url::parse(&format!("http://127.0.0.1{path_and_query}"))
        .with_context(|| format!("parse callback path `{path_and_query}`"))?;

    let mut state = None;
    let mut token = None;
    let mut error = None;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "state" => state = Some(v.into_owned()),
            "token" => token = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            _ => {}
        }
    }

    if let Some(err) = error {
        let body = callback_page_html(
            base,
            "Login failed",
            "Login failed",
            &format!("<p>{}</p>", escape_html(&err)),
        );
        send_response(&mut socket, 400, "Bad Request", "text/html", &body).await;
        if err == "access_denied" {
            return Err(LoginCanceled("login failed: access_denied").into());
        }
        return Err(anyhow!("login failed: {err}"));
    }
    let state = state.ok_or_else(|| anyhow!("callback missing `state`"))?;
    if state != expected_state {
        send_response(
            &mut socket,
            400,
            "Bad Request",
            "text/plain",
            "state mismatch",
        )
        .await;
        return Err(anyhow!("state mismatch — refusing the token"));
    }
    let token = token.ok_or_else(|| anyhow!("callback missing `token`"))?;
    let body = callback_page_html(
        base,
        "Browser sign-in complete",
        "Browser sign-in complete",
        "<p>Return to the terminal to finish signing in.</p>",
    );
    send_response(&mut socket, 200, "OK", "text/html", &body).await;
    Ok(token)
}

async fn send_response(
    socket: &mut tokio::net::TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &str,
) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.len(),
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;
}

/// Best-effort browser open. The URL is always printed too, so a
/// headless or SSH session can copy it manually.
pub fn open_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let opener = ("open", vec![url.to_string()]);
    #[cfg(not(target_os = "macos"))]
    let opener = ("xdg-open", vec![url.to_string()]);

    let (cmd, args) = opener;
    let _ = std::process::Command::new(cmd)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn random_state() -> String {
    // 128 bits hex — enough to defeat any accidental collision between
    // concurrent `navigator site login` runs on the same host.
    let a: u64 = rand::random();
    let b: u64 = rand::random();
    format!("{a:016x}{b:016x}")
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Build the `/auth/cli/start` URL the browser is sent to. The query separator
/// remains literal; only the parameter values are percent-encoded.
fn build_start_url(base: &str, redirect_uri: &str, state: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("redirect", redirect_uri)
        .append_pair("state", state)
        .finish();
    format!("{base}/auth/cli/start?{query}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    async fn drive_a_callback(addr: SocketAddr, query: &str) {
        send(
            addr,
            &format!("GET {query} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
        .await;
    }

    /// Send `request` to the loopback listener and read its whole answer.
    async fn send(addr: SocketAddr, request: &str) -> String {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        s.shutdown().await.unwrap();
        let mut answer = String::new();
        let _ = s.read_to_string(&mut answer).await;
        answer
    }

    const TEST_BASE: &str = "https://www.neonlaw.com";

    #[test]
    fn a_replacement_requires_consent_for_account_changes_and_reduced_roles() {
        let previous = HostCredential {
            token: "original-session".into(),
            person_email: Some("lawyer@example.com".into()),
            role: Some("lawyer".into()),
            expires_at: 1,
        };
        for (email, role, expected) in [
            ("Lawyer@example.com", "lawyer", false),
            ("lawyer@example.com", "admin", false),
            ("lawyer@example.com", "client", true),
            ("other@example.com", "lawyer", true),
        ] {
            let next = WhoAmI {
                email: Some(email.into()),
                role: role.into(),
                exp: 2,
            };
            assert_eq!(requires_identity_confirmation(&previous, &next), expected);
        }
    }

    #[test]
    fn a_credential_without_identity_metadata_can_renew_as_a_lawyer() {
        let previous = HostCredential {
            token: "original-session".into(),
            person_email: None,
            role: None,
            expires_at: 1,
        };
        for (role, expected) in [("lawyer", false), ("client", true)] {
            let next = WhoAmI {
                email: Some("lawyer@example.com".into()),
                role: role.into(),
                exp: 2,
            };
            assert_eq!(requires_identity_confirmation(&previous, &next), expected);
        }
    }

    #[tokio::test]
    async fn fragmented_callback_waits_for_the_complete_request_line() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server =
            tokio::spawn(async move { wait_for_token(listener, "the-nonce", TEST_BASE).await });
        let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
        socket.write_all(b"GET /cb?token=sess.blob").await.unwrap();
        let mut byte = [0u8; 1];
        assert!(
            tokio::time::timeout(Duration::from_millis(100), socket.read(&mut byte))
                .await
                .is_err(),
            "callback was processed before the request line arrived"
        );
        socket
            .write_all(b"&state=the-nonce HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert_eq!(server.await.unwrap().unwrap(), "sess.blob");
    }

    #[tokio::test]
    async fn a_callback_that_is_not_the_minted_redirect_is_refused() {
        for (request, reason) in [
            (
                "GET /cb?token=sess.blob HTTP/1.1\r\n\r\n",
                "callback missing `state`",
            ),
            (
                "GET /cb?state=the-nonce&scope=1 HTTP/1.1\r\n\r\n",
                "callback missing `token`",
            ),
            ("GET\r\n\r\n", "malformed request line: GET"),
            ("", "empty callback request"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server =
                tokio::spawn(async move { wait_for_token(listener, "the-nonce", TEST_BASE).await });
            send(addr, request).await;
            let err = server.await.unwrap().unwrap_err();
            assert_eq!(err.to_string(), reason);
        }
    }

    #[tokio::test]
    async fn the_browser_is_told_to_return_to_the_terminal_or_shown_a_callback_failure() {
        for (query, status, page) in [
            (
                "/cb?token=sess.blob&state=the-nonce",
                "HTTP/1.1 200 OK",
                "Browser sign-in complete",
            ),
            (
                "/cb?error=%3Cb%3Edenied&state=the-nonce",
                "HTTP/1.1 400 Bad Request",
                "&lt;b&gt;denied",
            ),
            (
                "/cb?token=sess.blob&state=tampered",
                "HTTP/1.1 400 Bad Request",
                "state mismatch",
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server =
                tokio::spawn(async move { wait_for_token(listener, "the-nonce", TEST_BASE).await });
            let answer = send(addr, &format!("GET {query} HTTP/1.1\r\n\r\n")).await;
            let _ = server.await.unwrap();
            assert!(answer.starts_with(status));
            assert!(answer.contains(page));
        }
    }

    #[tokio::test]
    async fn whoami_reads_the_identity_a_minted_token_resolves_to() {
        use wiremock::matchers::{header, method, path};
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(method("GET"))
            .and(path("/auth/cli/whoami"))
            .and(header("authorization", "Bearer minted"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "email": "lawyer@example.com", "role": "lawyer", "exp": 4_102_444_800_i64
                })),
            )
            .mount(&server)
            .await;
        let who = fetch_whoami(&server.uri(), "minted").await.unwrap();
        assert_eq!(who.email.as_deref(), Some("lawyer@example.com"));
        assert_eq!((who.role.as_str(), who.exp), ("lawyer", 4_102_444_800));

        let refused = fetch_whoami(&server.uri(), "forged").await.unwrap_err();
        assert_eq!(
            refused.to_string(),
            "whoami check failed: 404 Not Found (the minted token was not accepted)"
        );
        let plaintext = fetch_whoami("http://deployment.example.com", "minted").await;
        assert!(plaintext.is_err(), "a remote plaintext origin is refused");
    }

    #[tokio::test]
    async fn login_refuses_a_brand_site_before_opening_a_browser() {
        use wiremock::matchers::{method, path};
        let firm = wiremock::MockServer::start().await;
        wiremock::Mock::given(method("GET"))
            .and(path("/auth/cli/whoami"))
            .respond_with(wiremock::ResponseTemplate::new(401))
            .mount(&firm)
            .await;
        ensure_firm_host(&firm.uri()).await.unwrap();

        let brand = wiremock::MockServer::start().await;
        let mut progress = Vec::new();
        let refused = login(&brand.uri(), true, &mut progress, false)
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("your firm's URL"), "{refused}");
        assert!(progress.is_empty(), "no browser step starts");
    }

    #[test]
    fn a_login_is_chosen_by_host_or_by_being_the_only_one() {
        let mut creds = credentials::Credentials::default();
        let none = resolve_base(None, &creds).unwrap_err().to_string();
        assert!(none.contains("no stored logins"), "{none}");
        assert_eq!(
            resolve_base(Some("deployment.example.com/"), &creds).unwrap(),
            "https://deployment.example.com"
        );
        let stored = |token: &str| HostCredential {
            token: token.to_string(),
            person_email: None,
            role: None,
            expires_at: 0,
        };
        creds.set("https://one.example.com", stored("one"));
        assert_eq!(
            resolve_base(None, &creds).unwrap(),
            "https://one.example.com"
        );
        creds.set("https://two.example.com", stored("two"));
        let several = resolve_base(None, &creds).unwrap_err().to_string();
        assert!(several.contains("pass --host to choose one"), "{several}");
    }

    #[tokio::test]
    async fn callback_returns_token_on_state_match() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server =
            tokio::spawn(async move { wait_for_token(listener, "the-nonce", TEST_BASE).await });
        drive_a_callback(addr, "/cb?token=sess.blob&state=the-nonce").await;
        let token = server.await.unwrap().unwrap();
        assert_eq!(token, "sess.blob");
    }

    #[tokio::test]
    async fn callback_rejects_state_mismatch() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server =
            tokio::spawn(async move { wait_for_token(listener, "the-nonce", TEST_BASE).await });
        drive_a_callback(addr, "/cb?token=sess.blob&state=tampered").await;
        let err = server.await.unwrap().unwrap_err();
        assert!(format!("{err:#}").contains("state mismatch"));
    }

    #[tokio::test]
    async fn callback_surfaces_an_error_param() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server =
            tokio::spawn(async move { wait_for_token(listener, "the-nonce", TEST_BASE).await });
        drive_a_callback(addr, "/cb?error=access_denied&state=the-nonce").await;
        let err = server.await.unwrap().unwrap_err();
        assert!(format!("{err:#}").contains("access_denied"));
    }

    #[test]
    fn callback_page_carries_the_theme_and_gorp_face_from_base() {
        let html = callback_page_html(
            TEST_BASE,
            "Browser sign-in complete",
            "Browser sign-in complete",
            "<p>Return to the terminal to finish signing in.</p>",
        );
        assert!(
            html.contains(&format!(r#"href="{TEST_BASE}/public/css/theme.css""#)),
            "theme stylesheet: {html}"
        );
        assert!(html.contains("GORP Serif"), "brand face: {html}");
        assert!(
            html.contains(&format!("{TEST_BASE}/public/fonts/gorp-serif/")),
            "font src absolute against base: {html}"
        );
    }

    #[test]
    fn callback_page_escapes_an_untrusted_error_value() {
        let html = callback_page_html(
            TEST_BASE,
            "Login failed",
            "Login failed",
            &format!("<p>{}</p>", escape_html("<script>evil()</script>")),
        );
        assert!(
            !html.contains("<script>evil()</script>"),
            "raw markup leaked: {html}"
        );
        assert!(html.contains("&lt;script&gt;"), "escaped instead: {html}");
        assert_eq!(
            escape_html("Q&A \"quoted\" isn't markup"),
            "Q&amp;A &quot;quoted&quot; isn&#39;t markup"
        );
    }

    #[test]
    fn random_state_is_32_hex_chars_and_unique() {
        let a = random_state();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, random_state());
    }

    /// The OAuth start URL keeps its query separator literal and passes the
    /// complete URL to the platform opener.
    #[test]
    fn start_url_carries_a_literal_ampersand_not_the_html_entity() {
        let url = build_start_url(TEST_BASE, "http://127.0.0.1:53076/cb", "c27930b5deadbeef");
        assert!(
            url.contains("redirect=http%3A%2F%2F127.0.0.1%3A53076%2Fcb&state=c27930b5deadbeef"),
            "{url}"
        );
        assert!(!url.contains("&amp;"), "{url}");
    }

    #[tokio::test]
    async fn a_changed_account_without_a_terminal_keeps_the_stored_session() {
        let previous = HostCredential {
            token: String::new(),
            person_email: Some("pat@example.test".into()),
            role: Some("lawyer".into()),
            expires_at: i64::MAX,
        };
        let mut progress = Vec::new();
        let base = "https://navigator.example.com";
        let error = confirm_replacement(base, &previous, &mut progress, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("navigator site login --host"));
        let shown = String::from_utf8(progress).unwrap();
        assert!(
            shown.starts_with("Stored account: pat@example.test"),
            "{shown}"
        );
    }

    #[tokio::test]
    async fn an_overlong_malformed_or_unfinished_callback_line_is_refused() {
        const PATIENCE: std::time::Duration = std::time::Duration::from_millis(500);
        for (request, refusal) in [
            ("a".repeat(8192), "callback request line is too long"),
            ("GET :70000 HTTP/1.1\r\n".to_owned(), "parse callback path"),
            ("GET /cb".to_owned(), "timed out reading callback request"),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let mut caller = tokio::net::TcpStream::connect(addr).await.unwrap();
            caller.write_all(request.as_bytes()).await.unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let refused =
                handle_callback_socket(socket, "state", "http://127.0.0.1:1", PATIENCE).await;
            let error = refused.unwrap_err();
            assert!(error.to_string().contains(refusal), "{error}");
        }
    }

    /// A terminal that closed: it takes `lines` lines and refuses the next.
    struct ClosesAfter {
        lines: usize,
    }

    impl Write for ClosesAfter {
        fn write(&mut self, text: &[u8]) -> io::Result<usize> {
            let written = text.split(|byte| *byte == b'\n').count() - 1;
            if self.lines == 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.lines -= written.min(self.lines);
            Ok(text.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The sign-in address and the account in question reach the operator, or
    /// the sign-in ends there.
    #[tokio::test]
    async fn a_sign_in_the_operator_cannot_read_ends_before_the_redirect() {
        use wiremock::matchers::{method, path};
        let firm = wiremock::MockServer::start().await;
        wiremock::Mock::given(method("GET"))
            .and(path("/auth/cli/whoami"))
            .respond_with(wiremock::ResponseTemplate::new(401))
            .mount(&firm)
            .await;
        let _credentials = crate::test_paths::stored_login(&firm.uri());
        for lines in 0..=4 {
            let mut progress = ClosesAfter { lines };
            let ended = login(&firm.uri(), true, &mut progress, false).await;
            assert!(ended.unwrap_err().is::<io::Error>());
        }
        let previous = HostCredential {
            token: String::new(),
            person_email: Some("pat@example.test".into()),
            role: Some("lawyer".into()),
            expires_at: i64::MAX,
        };
        let mut progress = ClosesAfter { lines: 0 };
        let base = "https://navigator.example.com";
        let ended = confirm_replacement(base, &previous, &mut progress, true).await;
        assert!(ended.unwrap_err().is::<io::Error>());
        let mut progress = ClosesAfter { lines: 1 };
        let ended = confirm_replacement(base, &previous, &mut progress, false).await;
        assert!(ended.unwrap_err().is::<LoginCanceled>());
    }
}
