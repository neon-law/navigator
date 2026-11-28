//! `dev browser-e2e` — reproduce `deploy.yml`'s `integration` browser
//! gate locally with one command.
//!
//! The release rehearsal uses the same pinned browser, Nextest `ci`
//! profile, serial execution, and stack budget as the integration job.
//! Nextest records a test that passes on retry as `FLAKY` in its output
//! and `JUnit` report; exhausted retries fail the gate.
//!
//! This command assembles that harness against the caller's worktree:
//!
//! 1. resolve + cache the **pinned** Chrome for Testing build for the
//!    host ([`super::chrome`]) — the same version `deploy.yml` pins,
//! 2. start that build's chromedriver on a free port,
//! 3. verify the web server is reachable (web runs
//!    on the host — this command does not manage either lifecycle),
//! 4. `grant-lawyer` against the caller's store (the worktree
//!    database the host `web` actually reads), and
//! 5. run `browser_e2e`, `accessibility_e2e`, and `notation_preview_layout` through Nextest's `ci` profile with the CI env
//!    (`CHROME_BINARY` / `WEBDRIVER_URL` / `NAV_BASE_URL` /
//!    `NAV_REQUIRE_HARNESS=1` / `NAVIGATOR_TEST_POSTGRES_PORT`) so a "harness
//!    unreachable" self-skip panics instead of passing green.
//!
//! The KIND Rauthy client registers the worktree's loopback redirect
//! through `k8s/overlays/kind/rauthy/local-fixture.yaml`.
//!
//! ## Testing
//!
//! The orchestration shells out to `chromedriver`/`cargo nextest` against
//! a live cluster, so it isn't unit-tested (same policy as
//! `super::e2e`). The pure decision logic that can drift — base-URL
//! resolution, the assembled test env, and URL host/port parsing — is
//! covered by the `tests` module below.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use super::{chrome, e2e, require_tools, run};

/// The axe-core tags the accessibility suite audits: WCAG 2.0 and 2.1,
/// levels A and AA. axe's best-practice rules are advice, not conformance, so
/// they are not selected. [`AXE_POLICY_SUITE`] enforces this policy.
const AXE_WCAG_TAGS: [&str; 4] = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];

/// The suite that carries the axe policy. Beyond the tags, it fails on the
/// one undecided `color-contrast` shape that is a defect (text over no
/// declared background: a null `bgColor` with no `messageKey`), and it audits
/// the `/design` component gallery as a whole document in both colour
/// schemes. `the_axe_suite_carries_the_component_policy` pins all three.
const AXE_POLICY_SUITE: &str = "accessibility_e2e";

/// Loopback port of the disposable PostgreSQL fixture in `docs/test-database.md`.
/// CI's integration job passes a published port instead; an explicit
/// `NAVIGATOR_TEST_POSTGRES_PORT` always wins.
const DISPOSABLE_POSTGRES_PORT: &str = "25432";

/// The suites selected by the CI `integration` gate.
const SUITES: [&str; 3] = [
    "browser_e2e",
    "accessibility_e2e",
    "notation_preview_layout",
];

/// `dev browser-e2e`: run the deploy.yml browser gate against the
/// caller's worktree.
pub fn run_browser_e2e(base_url: Option<&str>) -> Result<()> {
    require_tools(&["cargo", "cargo-nextest"])?;
    let base_url = resolve_base_url(base_url, std::env::var("PORT").ok().as_deref())?;

    // The browser walk hits the host web server, which must already be up.
    // This command drives the pinned browser against it — it does not stand
    // up the KIND fixture or the host `web` (the worktree loop owns those).
    let (web_host, web_port) = host_port_from_url(&base_url)?;
    eprintln!("=== verifying web reachable at {base_url} ===");
    wait_for_host_port(&web_host, web_port)
        .context("web server unreachable — start it with `cargo run -p neon`")?;

    // Resolve the pinned Chrome build and launch its chromedriver on a
    // free port; the guard kills it when this function returns.
    let cft = chrome::resolve()?;
    let driver_port = free_port()?;
    let _driver = Chromedriver::start(&cft.chromedriver, driver_port)?;
    let webdriver_url = format!("http://127.0.0.1:{driver_port}");

    // Grant against the same admitted PostgreSQL target the host web reads;
    // the compatibility handle is inert and opens no Source connection.
    e2e::grant_lawyer_at()?;

    let stack = std::env::var("RUST_MIN_STACK").ok();
    let postgres_port = postgres_test_port_env();
    let env = cargo_test_env(
        &cft.chrome,
        &webdriver_url,
        &base_url,
        stack.as_deref(),
        &postgres_port,
    );
    eprintln!(
        "=== axe policy ({AXE_POLICY_SUITE}): {}; text over no declared background fails; \
         /design audited in light and dark ===",
        AXE_WCAG_TAGS.join(", ")
    );
    // One run owns the ci profile's single JUnit report. Independent runs
    // overwrite it and return early before later binaries after a failure.
    eprintln!(
        "=== browser gate: {} (ci profile, pinned Chrome, NAV_REQUIRE_HARNESS=1) ===",
        SUITES.join(" + ")
    );
    let mut cmd = browser_test_command();
    for (key, value) in &env {
        cmd.env(key, value);
    }
    run(&mut cmd).context(
        "browser gate failed — inspect the complete Nextest report for test failures \
         or a harness the suites could not reach",
    )?;
    eprintln!("=== browser gate green: {} ===", SUITES.join(" + "));
    Ok(())
}

/// Select all browser binaries in one serial, non-fail-fast run so one report
/// retains every suite and its retry outcomes, even when a different suite fails.
fn browser_test_command() -> Command {
    let mut cmd = Command::new("cargo");
    cmd.args(["nextest", "run", "-p", "server"]);
    for suite in SUITES {
        cmd.args(["--test", suite]);
    }
    cmd.args([
        "--profile",
        "ci",
        "--no-fail-fast",
        "--test-threads",
        "1",
        "--no-capture",
    ]);
    cmd
}

/// Resolve the web base URL: an explicit `--base-url`/`$NAV_BASE_URL`
/// wins, else derive `http://localhost:$PORT` from the worktree
/// `.devx/env`. Pure.
fn resolve_base_url(explicit: Option<&str>, port_env: Option<&str>) -> Result<String> {
    if let Some(url) = explicit.and_then(non_empty) {
        return Ok(url.to_string());
    }
    if let Some(port) = port_env.and_then(non_empty) {
        return Ok(format!("http://localhost:{port}"));
    }
    bail!("no web URL — pass --base-url, set NAV_BASE_URL, or source .devx/env for PORT")
}

/// The env the browser/accessibility suites read, faithful to the
/// deploy.yml `integration` step. `CHROME_BINARY` pins the driver to
/// the resolved build; `NAV_REQUIRE_HARNESS=1` turns a self-skip into a
/// hard failure. Pure.
fn postgres_test_port_env() -> String {
    std::env::var("NAVIGATOR_TEST_POSTGRES_PORT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DISPOSABLE_POSTGRES_PORT.to_string())
}

fn cargo_test_env(
    chrome: &Path,
    webdriver_url: &str,
    base_url: &str,
    stack: Option<&str>,
    postgres_port: &str,
) -> Vec<(&'static str, String)> {
    vec![
        ("CHROME_BINARY", chrome.display().to_string()),
        ("WEBDRIVER_URL", webdriver_url.to_string()),
        ("NAV_BASE_URL", base_url.to_string()),
        ("NAV_REQUIRE_HARNESS", "1".to_string()),
        ("NAVIGATOR_TEST_POSTGRES_PORT", postgres_port.to_string()),
        // Match the release gate's stack budget for the practice preview fixture.
        ("RUST_MIN_STACK", stack.unwrap_or("33554432").to_string()),
    ]
}

/// Parse `host` + `port` out of a URL, applying the scheme's default
/// port when none is given. Pure.
fn host_port_from_url(raw: &str) -> Result<(String, u16)> {
    let url = url::Url::parse(raw).with_context(|| format!("parse URL {raw:?}"))?;
    let host = url
        .host_str()
        .with_context(|| format!("URL {raw:?} has no host"))?
        .to_string();
    let port = url
        .port_or_known_default()
        .with_context(|| format!("URL {raw:?} has no port and no known default"))?;
    Ok((host, port))
}

/// Wait up to 30s for `host:port` to accept a TCP connection. Unlike
/// `super::wait_for_tcp` (numeric `SocketAddr` only), this resolves
/// hostnames like `localhost` via `ToSocketAddrs`, which the URLs in
/// `NAV_BASE_URL` carries.
fn wait_for_host_port(host: &str, port: u16) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(addrs) = (host, port).to_socket_addrs() {
            for addr in addrs {
                if TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok() {
                    return Ok(());
                }
            }
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for {host}:{port} to accept connections");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Poll chromedriver's `WebDriver` `/status` endpoint until it reports `ready`,
/// mirroring deploy.yml's `curl http://localhost:9515/status` gate. Uses a raw
/// HTTP/1.1 GET over a `TcpStream` so the synchronous harness needs no async
/// runtime or extra dependency. `ready:true` means the driver can create a
/// session; a bound socket alone does not.
fn wait_for_chromedriver_ready(host: &str, port: u16) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if chromedriver_status_ready(host, port) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for chromedriver {host}:{port}/status to report ready");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// One `GET /status` probe: connects, sends the request, and returns `true`
/// only when the JSON body carries `"ready":true`. Any connect/IO/parse failure
/// is a not-ready signal, so the caller keeps polling until the deadline.
fn chromedriver_status_ready(host: &str, port: u16) -> bool {
    let Ok(mut addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    let Some(addr) = addrs.next() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let request =
        format!("GET /status HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = String::new();
    // Best-effort read; chromedriver closes the connection after the body.
    let _ = stream.read_to_string(&mut response);
    status_body_is_ready(&response)
}

/// True when an HTTP `/status` response is `200 OK` and its body reports
/// `"ready":true` (whitespace-tolerant). Kept pure so it is unit-testable
/// without a live chromedriver.
fn status_body_is_ready(response: &str) -> bool {
    let Some((headers, body)) = response.split_once("\r\n\r\n") else {
        return false;
    };
    if !headers
        .lines()
        .next()
        .is_some_and(|status_line| status_line.contains("200"))
    {
        return false;
    }
    body.split_whitespace()
        .collect::<String>()
        .contains("\"ready\":true")
}

fn non_empty(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Ask the OS for a free TCP port by binding to `:0` and reading it
/// back. A tiny race exists between release and chromedriver's bind,
/// acceptable for a dev harness.
fn free_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").context("bind ephemeral port")?;
    let port = listener.local_addr().context("read bound port")?.port();
    drop(listener);
    Ok(port)
}

/// A running chromedriver child that is killed on drop, so the browser
/// gate never leaks a driver process when the command returns or errors.
struct Chromedriver {
    child: Child,
}

impl Chromedriver {
    fn start(binary: &Path, port: u16) -> Result<Self> {
        eprintln!(
            "=== starting chromedriver ({}) on :{port} ===",
            binary.display()
        );
        // `--allowed-origins=*` mirrors the deploy.yml chromedriver invocation
        // exactly: WebDriver clients send no Origin header so current builds
        // accept without it, but chromedriver builds that enforce request
        // origins would pass the TCP readiness check and then reject the first
        // session — a harness failure under NAV_REQUIRE_HARNESS=1 that CI never
        // hits. Matching the flag keeps local parity honest.
        let child = Command::new(binary)
            .arg(format!("--port={port}"))
            .arg("--allowed-ips=127.0.0.1")
            .arg("--allowed-origins=*")
            .spawn()
            .with_context(|| format!("spawn chromedriver {}", binary.display()))?;
        let driver = Self { child };
        // Poll the WebDriver `/status` endpoint the same way deploy.yml does
        // (`curl http://localhost:9515/status`): a bound TCP port only proves the
        // socket is listening, not that the HTTP API can serve a session. On a
        // loaded machine chromedriver binds well before `/status` reports
        // `ready`, so gating on `/session`-readiness — not a fixed sleep — keeps
        // the local harness from failing where CI would still be polling.
        wait_for_chromedriver_ready("127.0.0.1", port)
            .context("chromedriver never reported ready on /status")?;
        Ok(driver)
    }
}

impl Drop for Chromedriver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_browser_binaries_share_one_serial_non_fail_fast_report_run() {
        let command = browser_test_command();
        assert_eq!(command.get_program(), "cargo");
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        assert_eq!(&args[..4], ["nextest", "run", "-p", "server"]);
        let selected: Vec<_> = args
            .windows(2)
            .filter_map(|pair| (pair[0] == "--test").then_some(pair[1]))
            .collect();
        assert_eq!(
            selected,
            [
                "browser_e2e",
                "accessibility_e2e",
                "notation_preview_layout"
            ]
        );
        assert!(args.windows(2).any(|pair| pair == ["--profile", "ci"]));
        assert!(args.windows(2).any(|pair| pair == ["--test-threads", "1"]));
        assert!(args.contains(&"--no-fail-fast"));
        assert!(args.contains(&"--no-capture"));
    }

    #[test]
    fn resolve_base_url_prefers_explicit_then_port() {
        assert_eq!(
            resolve_base_url(Some("http://localhost:3091"), Some("3091")).unwrap(),
            "http://localhost:3091"
        );
        assert_eq!(
            resolve_base_url(None, Some("3091")).unwrap(),
            "http://localhost:3091"
        );
        assert_eq!(
            resolve_base_url(Some("  "), Some("3050")).unwrap(),
            "http://localhost:3050"
        );
        assert!(resolve_base_url(None, None).is_err());
        assert!(resolve_base_url(Some(""), Some("")).is_err());
    }

    #[test]
    fn cargo_test_env_carries_the_ci_contract() {
        let env = cargo_test_env(
            Path::new("/cache/chrome"),
            "http://127.0.0.1:9611",
            "http://localhost:3091",
            None,
            "25432",
        );
        let get = |k: &str| {
            env.iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("CHROME_BINARY"), Some("/cache/chrome"));
        assert_eq!(get("WEBDRIVER_URL"), Some("http://127.0.0.1:9611"));
        assert_eq!(get("NAV_BASE_URL"), Some("http://localhost:3091"));
        assert_eq!(get("NAV_REQUIRE_HARNESS"), Some("1"));
        assert_eq!(get("NAVIGATOR_TEST_POSTGRES_PORT"), Some("25432"));
        assert_eq!(get("RUST_MIN_STACK"), Some("33554432"));
        let overridden = cargo_test_env(
            Path::new("/cache/chrome"),
            "http://127.0.0.1:9611",
            "http://localhost:3091",
            Some("67108864"),
            "25433",
        );
        assert!(overridden
            .iter()
            .any(|(key, value)| *key == "NAVIGATOR_TEST_POSTGRES_PORT" && value == "25433"));
        assert!(overridden
            .iter()
            .any(|(key, value)| *key == "RUST_MIN_STACK" && value == "67108864"));
    }

    #[test]
    fn host_port_from_url_reads_explicit_and_default_ports() {
        assert_eq!(
            host_port_from_url("http://localhost:3091").unwrap(),
            ("localhost".to_string(), 3091)
        );
        assert_eq!(
            host_port_from_url("ws://navigator:navigator@localhost:20024/db").unwrap(),
            ("localhost".to_string(), 20024)
        );
        assert_eq!(
            host_port_from_url("http://example.test/page").unwrap(),
            ("example.test".to_string(), 80)
        );
        assert!(host_port_from_url("not a url").is_err());
    }

    #[test]
    fn status_body_is_ready_gates_on_200_and_ready_true() {
        // chromedriver's real `/status` payload once it can serve a session.
        let ready = "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\n\r\n\
             {\"value\":{\"ready\":true,\"message\":\"ChromeDriver ready for new sessions.\"}}";
        assert!(status_body_is_ready(ready));
        // Whitespace between the key and value must not matter.
        let spaced = "HTTP/1.1 200 OK\r\n\r\n{\"value\": {\"ready\" : true } }";
        assert!(status_body_is_ready(spaced));
    }

    /// The suite this command runs carries the component library's axe
    /// policy: the four WCAG tags, the undecidable-contrast failure, and a
    /// `/design` audit in both colour schemes. A refactor of the suite that
    /// drops any of the three fails here, in the ordinary workspace run,
    /// rather than going unnoticed until the browser gate runs.
    #[test]
    fn the_axe_suite_carries_the_component_policy() {
        assert!(SUITES.contains(&AXE_POLICY_SUITE));
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../server/tests")
            .join(format!("{AXE_POLICY_SUITE}.rs"));
        let suite = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));

        let run_only = format!(
            "values: [{}]",
            AXE_WCAG_TAGS
                .iter()
                .map(|tag| format!("'{tag}'"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let flattened: String = suite
            .lines()
            .map(|line| line.trim_start().trim_end_matches('\\'))
            .collect();
        assert!(
            flattened.contains(&run_only),
            "{AXE_POLICY_SUITE} must run axe with exactly `{run_only}`"
        );
        assert!(
            suite.contains(r#"data["bgColor"].is_null() && data["messageKey"].is_null()"#),
            "{AXE_POLICY_SUITE} must fail text over no declared background"
        );
        assert!(
            suite.contains("report.undecidable_contrast.is_empty()"),
            "{AXE_POLICY_SUITE} must assert on the undecidable-contrast set"
        );

        let gallery = suite
            .split("async fn the_component_gallery_passes_axe()")
            .nth(1)
            .and_then(|rest| rest.split("#[tokio::test]").next())
            .expect("the /design component gate exists");
        assert!(
            gallery.contains("ColorScheme::both()"),
            "the /design audit must run in light and dark"
        );
        assert!(
            gallery.contains(r#""/design", DOCUMENT_AXE_SCOPE"#),
            "the /design audit must cover the whole document"
        );
    }

    #[test]
    fn status_body_is_ready_rejects_not_ready_and_errors() {
        // Bound but still starting up: `ready:false`.
        let not_ready = "HTTP/1.1 200 OK\r\n\r\n{\"value\":{\"ready\":false}}";
        assert!(!status_body_is_ready(not_ready));
        // Non-200 responses never count as ready.
        let unavailable = "HTTP/1.1 503 Service Unavailable\r\n\r\n{\"value\":{\"ready\":true}}";
        assert!(!status_body_is_ready(unavailable));
        // A truncated / header-less read is not ready.
        assert!(!status_body_is_ready("garbage"));
        assert!(!status_body_is_ready(""));
    }
}
