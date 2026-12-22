//! `hudson ops brand-readiness` — the bounded, per-host release-readiness
//! check ENG-808 requires.
//!
//! `cli::devx::ship` provisions a `ManagedCertificate` and an Ingress rule
//! for each host in the release inventory (`views::brand::release_brand_hosts`).
//! A `kubectl apply` can succeed while a certificate still sits in
//! `Provisioning`, and a primary-host `200` (the old `ship::smoke_check`)
//! says nothing about the other hosts or the apex redirects. This command is
//! the receipt:
//! for every host the release inventory covers, on the selected deployment's
//! own environment, it performs a real TLS handshake through the host's
//! ordinary trust store (never `-k`/insecure) and inspects the actual
//! response — the same "ordinary trust/hostname validation" a browser does —
//! then reports Ready/not-Ready per host and exits nonzero if any host is
//! not.
//!
//! Every check is bounded: one `curl` call per host with `--max-time`, no
//! retry loop and no polling for a certificate to become `Active` — this is
//! a point-in-time receipt, safe to rerun as often as the operator likes
//! (`cargo run -p hudson -- ops brand-readiness --deployment <name>`), not a
//! wait-until-ready gate.
//!
//! Every admitted production host must show its own `og:site_name` — the same
//! marker `features/tests/brand_routing.rs` and `server/tests/routes.rs`
//! already grep for. Staging has no public home page, so its host must redirect
//! to sign-in.

use std::process::Command;

use anyhow::{Context, Result};
use comfy_table::Table;

use views::brand::BrandKey;

use super::ship::ShipConfig;

/// One process invocation's result, abstracted so tests supply canned
/// `curl` output instead of dialing the network — the certificate-checker
/// sibling of `super::flake_hunt::CommandRunner`.
pub(crate) trait CommandRunner {
    fn run(&mut self, program: &str, args: &[String]) -> CommandOutcome;
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CommandOutcome {
    /// `None` when the process could not even be spawned (`curl` missing).
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) struct ProcessCommandRunner;

impl CommandRunner for ProcessCommandRunner {
    fn run(&mut self, program: &str, args: &[String]) -> CommandOutcome {
        match Command::new(program).args(args).output() {
            Ok(out) => CommandOutcome {
                exit_code: out.status.code(),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            },
            Err(err) => CommandOutcome {
                exit_code: None,
                stdout: String::new(),
                stderr: err.to_string(),
            },
        }
    }
}

/// The bounded outcome one host or apex check reaches. `Ready` is the only
/// passing variant; every other variant fails the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// An admitted brand served its own branded `200`, or an apex correctly
    /// redirected home.
    Ready,
    /// DNS did not resolve, or the connection was refused — `curl` exit 6/7.
    Unreachable,
    /// The bounded `--max-time` elapsed before the transaction completed.
    Timeout,
    /// The TLS handshake itself failed: untrusted chain, expired
    /// certificate, hostname/SAN mismatch, or the certificate is still
    /// `Provisioning` (which, from outside the cluster, looks identical to
    /// "no valid certificate yet" — this run cannot and does not distinguish
    /// pending from failed issuance without cluster access; it only proves
    /// the apex is not yet safe to call ready).
    CertificateNotReady,
    /// A brand's host answered but not with its own branded `200`.
    WrongBrandContent,
    /// Retained for readiness compatibility with deployments that still have
    /// a held-out registry entry.
    UnexpectedlyLive,
    /// An apex did not redirect to its own brand's canonical host, or the
    /// staging home page did not redirect to sign-in.
    RedirectFailure,
    /// A registered host answered with a status this check has no other
    /// bucket for.
    UnexpectedStatus,
}

impl Verdict {
    #[must_use]
    pub(crate) const fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// One host or apex's result: which brand it belongs to, the name checked,
/// the verdict, and a human-readable line naming why.
#[derive(Debug, Clone)]
pub(crate) struct HostReport {
    pub key: BrandKey,
    pub name: &'static str,
    pub verdict: Verdict,
    pub detail: String,
}

/// `curl` exit codes that mean the TLS handshake or certificate itself is
/// the problem — untrusted, expired, hostname/SAN mismatch, or otherwise
/// refused by the ordinary trust store curl carries. Never bypassed with
/// `-k`; this list exists so a *real* certificate problem is reported as
/// one instead of falling into the generic unreachable bucket.
const TLS_FAILURE_EXIT_CODES: &[i32] = &[35, 51, 58, 59, 60, 66, 77, 82, 83, 90, 91];

fn classify_transport_failure(outcome: &CommandOutcome) -> Option<Verdict> {
    match outcome.exit_code {
        Some(0) => None,
        Some(6 | 7) => Some(Verdict::Unreachable),
        Some(28) => Some(Verdict::Timeout),
        Some(code) if TLS_FAILURE_EXIT_CODES.contains(&code) => Some(Verdict::CertificateNotReady),
        _ => Some(Verdict::Unreachable),
    }
}

/// The first `HTTP/… <code>` status line `curl -D -` dumps, parsed. `curl`
/// dumps one such line per hop (redirects, 100-continue); the first is the
/// only one these checks ever need, since neither call here follows
/// redirects (`-L` is never passed).
fn parse_status_code(headers: &str) -> Option<u16> {
    headers
        .lines()
        .find(|line| line.starts_with("HTTP/"))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
}

/// The value of a `curl -D -` dumped header, case-insensitively, with any
/// trailing `\r` and surrounding whitespace trimmed.
fn parse_header<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().trim_end_matches('\r'))
    })
}

/// Whether `body` declares `site_name` as its `og:site_name` — the same
/// marker and both attribute-order spellings `features/tests/brand_routing.rs`
/// and `server/tests/routes.rs` already assert against.
/// An SSR renderer escapes `&` in attribute values (Dioxus writes `&#38;`),
/// so "Guieb & Shook" is matched in every spelling a page may carry. A page
/// may also follow the name with its entity suffix: the Guieb & Shook static
/// site (`portal::guieb_shook_site`) declares "Guieb & Shook P.C.".
fn declares_brand(body: &str, site_name: &str) -> bool {
    ["&", "&amp;", "&#38;"]
        .iter()
        .map(|amp| site_name.replace('&', amp))
        .any(|name| {
            body.contains(&format!("og:site_name\" content=\"{name}\""))
                || body.contains(&format!("og:site_name\" content=\"{name} "))
                || body.contains(&format!("content=\"{name}\" property=\"og:site_name\""))
        })
}

/// Every (key, host) pair this deployment's environment must prove ready from
/// the release inventory (`views::brand::release_brand_hosts`): its own public
/// host, and on a production row every host but the staging host — the same
/// split `ops ship` serves through `additional_brand_bindings`. The row's
/// `NAVIGATOR_STAGING` flag decides staging, never its host.
pub(crate) fn release_targets(public_host: &str, staging: bool) -> Vec<(BrandKey, &'static str)> {
    views::brand::release_brand_hosts()
        .into_iter()
        .filter(|(_, host)| {
            host.eq_ignore_ascii_case(public_host)
                || (!staging && !views::brand::is_staging_host(host))
        })
        .collect()
}

/// Where the staging deployment sends `GET /`: it has no public home page.
const STAGING_HOME_REDIRECT: &str = "/auth/login";

/// Check one registered host: a real TLS handshake and HTTP `GET /` through
/// the ordinary trust store, then the brand-appropriate expectation — an
/// admitted brand's own `og:site_name` at `200`, or on staging the `303` to
/// sign-in.
pub(crate) fn check_host<R: CommandRunner>(
    runner: &mut R,
    key: BrandKey,
    host: &'static str,
    expected_site_name: &str,
    staging: bool,
    timeout_secs: u32,
) -> HostReport {
    let url = format!("https://{host}/");
    let outcome = runner.run(
        "curl",
        &[
            "-sS".into(),
            "--max-time".into(),
            timeout_secs.to_string(),
            "-D".into(),
            "-".into(),
            url,
        ],
    );
    if let Some(verdict) = classify_transport_failure(&outcome) {
        return HostReport {
            key,
            name: host,
            verdict,
            detail: format!(
                "curl exit {:?}: {}",
                outcome.exit_code,
                outcome.stderr.trim()
            ),
        };
    }
    let status = parse_status_code(&outcome.stdout);
    if staging {
        let location = parse_header(&outcome.stdout, "location");
        let ready = status == Some(303) && location == Some(STAGING_HOME_REDIRECT);
        return HostReport {
            key,
            name: host,
            verdict: if ready {
                Verdict::Ready
            } else {
                Verdict::RedirectFailure
            },
            detail: format!(
                "expected 303 to {STAGING_HOME_REDIRECT}, got status {status:?} location {location:?}"
            ),
        };
    }
    if key.is_live() {
        if status == Some(200) && declares_brand(&outcome.stdout, expected_site_name) {
            return HostReport {
                key,
                name: host,
                verdict: Verdict::Ready,
                detail: format!("200, og:site_name={expected_site_name:?}"),
            };
        }
        return HostReport {
            key,
            name: host,
            verdict: Verdict::WrongBrandContent,
            detail: format!("expected 200 branded {expected_site_name:?}, got status {status:?}"),
        };
    }
    match status {
        Some(404) => HostReport {
            key,
            name: host,
            verdict: Verdict::Ready,
            detail: "404 (held out, as expected)".to_string(),
        },
        Some(200) => HostReport {
            key,
            name: host,
            verdict: Verdict::UnexpectedlyLive,
            detail: "held-out brand served 200 — host-admission regression".to_string(),
        },
        _ => HostReport {
            key,
            name: host,
            verdict: Verdict::UnexpectedStatus,
            detail: format!("expected 404 (held out), got {status:?}"),
        },
    }
}

/// Check one live brand's apex: it must redirect to that brand's own
/// canonical `www` host over a trusted HTTPS handshake — never a TLS error,
/// and never another brand's host. Held-out brands are skipped: their DNS is
/// not expected to point anywhere yet (see `views::brand::BrandKey::apex`).
pub(crate) fn check_apex_redirect<R: CommandRunner>(
    runner: &mut R,
    key: BrandKey,
    timeout_secs: u32,
) -> HostReport {
    // A brand on a `neonlaw.com` subdomain has no naked domain to redirect.
    let Some(apex) = key.apex() else {
        return HostReport {
            key,
            name: key.canonical_host(),
            verdict: Verdict::Ready,
            detail: "no naked domain of its own".to_string(),
        };
    };
    let url = format!("https://{apex}/");
    let outcome = runner.run(
        "curl",
        &[
            "-sS".into(),
            "--max-time".into(),
            timeout_secs.to_string(),
            "-D".into(),
            "-".into(),
            "-o".into(),
            "/dev/null".into(),
            url,
        ],
    );
    if let Some(verdict) = classify_transport_failure(&outcome) {
        return HostReport {
            key,
            name: apex,
            verdict,
            detail: format!(
                "curl exit {:?}: {}",
                outcome.exit_code,
                outcome.stderr.trim()
            ),
        };
    }
    let status = parse_status_code(&outcome.stdout);
    let location = parse_header(&outcome.stdout, "location");
    let expected = format!("https://{}/", key.canonical_host());
    let redirected_home =
        location.is_some_and(|loc| loc.trim_end_matches('/') == expected.trim_end_matches('/'));
    if matches!(status, Some(301 | 302 | 308)) && redirected_home {
        HostReport {
            key,
            name: apex,
            verdict: Verdict::Ready,
            detail: format!("redirects to {expected}"),
        }
    } else {
        HostReport {
            key,
            name: apex,
            verdict: Verdict::RedirectFailure,
            detail: format!(
                "expected a redirect to {expected}, got status {status:?} location {location:?}"
            ),
        }
    }
}

/// Run every check this deployment's environment owes: every release-
/// inventory host, plus the apex redirect of every live brand among them.
pub(crate) fn run_with<R: CommandRunner>(
    runner: &mut R,
    cfg: &ShipConfig,
    timeout_secs: u32,
) -> Vec<HostReport> {
    let targets = release_targets(&cfg.public_host, cfg.staging);
    let mut reports: Vec<HostReport> = targets
        .iter()
        .copied()
        .map(|(key, host)| {
            let expected_site_name = key
                .resolve_branding(&views::brand::DEFAULT_BRANDING)
                .firm
                .site_name;
            check_host(
                runner,
                key,
                host,
                expected_site_name,
                cfg.staging,
                timeout_secs,
            )
        })
        .collect();
    // Each apex redirects to its key's own `www` host, so the environment
    // serving that host owns the check.
    for (key, _) in targets {
        if key.is_live() && key.apex().is_some() {
            reports.push(check_apex_redirect(runner, key, timeout_secs));
        }
    }
    reports
}

fn print_report(cfg: &ShipConfig, reports: &[HostReport]) {
    let mut table = Table::new();
    table.set_header(vec!["brand", "host", "verdict", "detail"]);
    for report in reports {
        table.add_row(vec![
            report.key.as_str().to_string(),
            report.name.to_string(),
            format!("{:?}", report.verdict),
            report.detail.clone(),
        ]);
    }
    eprintln!("==> brand release readiness for {}\n{table}", cfg.name);
}

/// `ops brand-readiness --deployment <name>`: the real entry point. Bounded,
/// safe to rerun, and non-mutating — it never issues, orders, or applies
/// anything; see `ops dns setup --redirect-apex-to-www` and `ops ship` for
/// the commands that provision what this one only verifies.
pub fn run(cfg: &ShipConfig, timeout_secs: u32) -> Result<()> {
    let mut runner = ProcessCommandRunner;
    conclude(cfg, &run_with(&mut runner, cfg, timeout_secs))
}

/// Print the table and turn the reports into the command's exit: `Ok` only
/// when every check is ready, else an error naming each failed host.
fn conclude(cfg: &ShipConfig, reports: &[HostReport]) -> Result<()> {
    print_report(cfg, reports);
    let failed: Vec<&HostReport> = reports.iter().filter(|r| !r.verdict.is_ready()).collect();
    if failed.is_empty() {
        eprintln!(
            "==> all {} release-readiness checks passed for {}",
            reports.len(),
            cfg.name
        );
        return Ok(());
    }
    anyhow::bail!(
        "{} of {} release-readiness checks failed for {}: {}",
        failed.len(),
        reports.len(),
        cfg.name,
        failed
            .iter()
            .map(|r| format!("{} ({:?})", r.name, r.verdict))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `hudson ops brand-readiness`: resolve the deployment, then run.
pub fn run_for_deployment(
    deployment: &str,
    deployments_dir: Option<&std::path::Path>,
    project_id: Option<&str>,
    timeout_secs: u32,
) -> Result<()> {
    let loaded = if let Some(project) = project_id {
        super::deployment_config::load(project, deployment)?
    } else {
        let root = super::deployments::root(deployments_dir)?;
        super::deployments::Deployment::load(&root, deployment)?
    };
    let cfg = ShipConfig::from_deployment(&loaded)
        .with_context(|| format!("resolve ShipConfig for deployment {deployment}"))?;
    run(&cfg, timeout_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scripted [`CommandRunner`]: each call to `run` pops the next
    /// programmed outcome, in order. Panics if more calls happen than were
    /// programmed — a test that doesn't script every call it expects is a
    /// test that doesn't know what it's actually asserting.
    struct ScriptedRunner {
        outcomes: std::collections::VecDeque<CommandOutcome>,
        calls: Vec<(String, Vec<String>)>,
    }

    impl ScriptedRunner {
        fn new(outcomes: Vec<CommandOutcome>) -> Self {
            Self {
                outcomes: outcomes.into(),
                calls: Vec::new(),
            }
        }
    }

    impl CommandRunner for ScriptedRunner {
        fn run(&mut self, program: &str, args: &[String]) -> CommandOutcome {
            self.calls.push((program.to_string(), args.to_vec()));
            self.outcomes
                .pop_front()
                .expect("more curl calls happened than this test scripted")
        }
    }

    fn ok_headers_and_body(status: u16, body: &str) -> CommandOutcome {
        CommandOutcome {
            exit_code: Some(0),
            stdout: format!("HTTP/1.1 {status} OK\r\ncontent-type: text/html\r\n\r\n{body}"),
            stderr: String::new(),
        }
    }

    fn transport_failure(exit_code: i32, stderr: &str) -> CommandOutcome {
        CommandOutcome {
            exit_code: Some(exit_code),
            stdout: String::new(),
            stderr: stderr.to_string(),
        }
    }

    /// A minimal [`ShipConfig`] naming only the field [`run_with`] actually
    /// reads (`public_host`); every other field is an arbitrary valid value.
    fn ship_config_for(public_host: &str) -> ShipConfig {
        ShipConfig {
            name: "test-deployment".into(),
            environment: store::DeploymentEnvironment::Dev,
            capabilities: store::deployment::DeploymentCapabilities::default(),

            project_id: "test-project".into(),
            location: "example-region".into(),
            cluster: "navigator".into(),
            registry: "ghcr.io/example/navigator".into(),
            namespace: "navigator".into(),
            web_image_name: "neon-server".into(),
            public_host: public_host.to_string(),
            staging: views::brand::is_staging_host(public_host),
            asset_base_url: format!("https://{public_host}/assets"),
            google_service_account_id: "navigator-web".into(),
            primary_domain: "neonlaw.com".into(),
            secret_name: "navigator-web-secrets".into(),
            context: "gke_test-project_example-region_navigator".into(),
        }
    }

    #[test]
    fn the_process_runner_reports_output_and_a_missing_program() {
        let echoed = ProcessCommandRunner.run("echo", &["ready".into()]);
        assert_eq!(echoed.exit_code, Some(0));
        assert_eq!(echoed.stdout.trim(), "ready");

        let missing = ProcessCommandRunner.run("navigator-no-such-program", &[]);
        assert_eq!(
            missing.exit_code, None,
            "a program that cannot spawn has no exit code"
        );
        assert!(!missing.stderr.is_empty());
    }

    #[test]
    fn a_dead_apex_is_reported() {
        let mut runner = ScriptedRunner::new(vec![transport_failure(60, "certificate problem")]);
        let dead = check_apex_redirect(&mut runner, BrandKey::GuiebShook, 5);
        assert_eq!(dead.verdict, Verdict::CertificateNotReady);
        assert!(dead.detail.contains("certificate problem"));
    }

    #[test]
    fn an_unrecognized_curl_exit_is_unreachable() {
        assert_eq!(
            classify_transport_failure(&transport_failure(1, "unsupported protocol")),
            Some(Verdict::Unreachable)
        );
    }

    #[test]
    fn an_unknown_deployment_is_refused_before_any_check() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("deployments")).expect("deployments tree");
        let err = run_for_deployment("no-such-row", Some(dir.path()), None, 5).unwrap_err();
        assert!(
            format!("{err:#}").contains("no-such-row"),
            "the error names the missing row: {err:#}"
        );
    }

    fn report(host: &'static str, verdict: Verdict) -> HostReport {
        HostReport {
            key: BrandKey::GuiebShook,
            name: host,
            verdict,
            detail: String::new(),
        }
    }

    #[test]
    fn concluding_passes_only_when_every_check_is_ready() {
        let cfg = ship_config_for("www.guiebshook.com");
        conclude(
            &cfg,
            &[
                report("www.guiebshook.com", Verdict::Ready),
                report("www.daybridgedivorce.com", Verdict::Ready),
            ],
        )
        .expect("every ready check passes");

        let err = conclude(
            &cfg,
            &[
                report("www.guiebshook.com", Verdict::CertificateNotReady),
                report("www.daybridgedivorce.com", Verdict::Ready),
                report("vestaestateplanning.com", Verdict::Unreachable),
            ],
        )
        .unwrap_err()
        .to_string();
        assert_eq!(
            err,
            "2 of 3 release-readiness checks failed for test-deployment: \
             www.guiebshook.com (CertificateNotReady), vestaestateplanning.com (Unreachable)"
        );
    }

    #[test]
    fn release_targets_matches_the_release_inventory() {
        let production = release_targets("www.guiebshook.com", false);
        let full_registry: Vec<(BrandKey, &str)> = views::brand::release_brand_hosts()
            .into_iter()
            .filter(|(key, _)| *key != BrandKey::Neon)
            .collect();
        assert_eq!(production, full_registry);
        assert!(production.contains(&(BrandKey::Daybridge, "www.daybridgedivorce.com")));
        assert_eq!(
            release_targets("www.neonlaw.com", true),
            [(BrandKey::Neon, "www.neonlaw.com")]
        );
        assert_eq!(
            release_targets("www.neonlaw.com", false),
            views::brand::release_brand_hosts(),
            "a production row still on the staging host proves every release host"
        );
    }

    #[test]
    fn a_live_brand_with_the_right_content_is_ready() {
        let mut runner = ScriptedRunner::new(vec![ok_headers_and_body(
            200,
            r#"<meta property="og:site_name" content="Neon Law">"#,
        )]);
        let report = check_host(
            &mut runner,
            BrandKey::Neon,
            "navigator.example.invalid",
            "Neon Law",
            false,
            10,
        );
        assert_eq!(report.verdict, Verdict::Ready);
    }

    #[test]
    fn a_site_name_with_an_ampersand_matches_its_html_escaped_spellings() {
        for body in [
            r#"<meta content="Guieb &#38; Shook" property="og:site_name"/>"#,
            r#"<meta property="og:site_name" content="Guieb &amp; Shook">"#,
            r#"<meta property="og:site_name" content="Guieb & Shook">"#,
            r#"<meta property="og:site_name" content="Guieb &amp; Shook P.C.">"#,
        ] {
            let mut runner = ScriptedRunner::new(vec![ok_headers_and_body(200, body)]);
            let report = check_host(
                &mut runner,
                BrandKey::GuiebShook,
                "www.guiebshook.com",
                "Guieb & Shook",
                false,
                10,
            );
            assert_eq!(report.verdict, Verdict::Ready, "{body}");
        }
    }

    fn staging_home(status: u16, location: &str) -> CommandOutcome {
        CommandOutcome {
            exit_code: Some(0),
            stdout: format!("HTTP/2 {status} \r\nlocation: {location}\r\n\r\n"),
            stderr: String::new(),
        }
    }

    #[test]
    fn the_staging_home_page_must_redirect_to_sign_in() {
        for (outcome, staging, verdict) in [
            (staging_home(303, "/auth/login"), true, Verdict::Ready),
            (
                staging_home(303, "/elsewhere"),
                true,
                Verdict::RedirectFailure,
            ),
            (
                ok_headers_and_body(500, "boom"),
                true,
                Verdict::RedirectFailure,
            ),
            (
                staging_home(303, "/auth/login"),
                false,
                Verdict::WrongBrandContent,
            ),
        ] {
            let mut runner = ScriptedRunner::new(vec![outcome]);
            let report = check_host(
                &mut runner,
                BrandKey::Neon,
                "www.neonlaw.com",
                "Neon Law",
                staging,
                10,
            );
            assert_eq!(report.verdict, verdict, "{}", report.detail);
        }
    }

    #[test]
    fn a_live_brand_serving_the_wrong_brand_content_fails() {
        let mut runner = ScriptedRunner::new(vec![ok_headers_and_body(
            200,
            r#"<meta property="og:site_name" content="Some Other Brand">"#,
        )]);
        let report = check_host(
            &mut runner,
            BrandKey::Neon,
            "navigator.example.invalid",
            "Neon Law",
            false,
            10,
        );
        assert_eq!(report.verdict, Verdict::WrongBrandContent);
    }

    #[test]
    fn a_live_brand_returning_a_non_200_fails() {
        let mut runner = ScriptedRunner::new(vec![ok_headers_and_body(500, "internal error")]);
        let report = check_host(
            &mut runner,
            BrandKey::Neon,
            "navigator.example.invalid",
            "Neon Law",
            false,
            10,
        );
        assert_eq!(report.verdict, Verdict::WrongBrandContent);
    }

    #[test]
    fn a_practice_brand_requires_its_public_home_page() {
        let mut runner = ScriptedRunner::new(vec![ok_headers_and_body(404, "not found")]);
        let report = check_host(
            &mut runner,
            BrandKey::Daybridge,
            "www.daybridgedivorce.com",
            "Guieb & Shook P.C.",
            false,
            10,
        );
        assert_eq!(report.verdict, Verdict::WrongBrandContent);
    }

    #[test]
    fn a_practice_brand_answering_200_in_its_own_brand_is_ready() {
        let mut runner = ScriptedRunner::new(vec![ok_headers_and_body(
            200,
            r#"<meta property="og:site_name" content="Guieb & Shook P.C.">"#,
        )]);
        let report = check_host(
            &mut runner,
            BrandKey::Daybridge,
            "www.daybridgedivorce.com",
            "Guieb & Shook P.C.",
            false,
            10,
        );
        assert_eq!(report.verdict, Verdict::Ready);
    }

    #[test]
    fn a_practice_brand_answering_500_fails() {
        let mut runner = ScriptedRunner::new(vec![ok_headers_and_body(500, "boom")]);
        let report = check_host(
            &mut runner,
            BrandKey::Daybridge,
            "www.daybridgedivorce.com",
            "Guieb & Shook P.C.",
            false,
            10,
        );
        assert_eq!(report.verdict, Verdict::WrongBrandContent);
    }

    #[test]
    fn dns_conflict_or_missing_host_is_unreachable() {
        for exit_code in [6, 7] {
            let mut runner =
                ScriptedRunner::new(vec![transport_failure(exit_code, "Could not resolve host")]);
            let report = check_host(
                &mut runner,
                BrandKey::Neon,
                "navigator.example.invalid",
                "Neon Law",
                false,
                10,
            );
            assert_eq!(report.verdict, Verdict::Unreachable, "exit {exit_code}");
        }
    }

    #[test]
    fn a_timeout_is_reported_as_a_timeout_not_unreachable() {
        let mut runner = ScriptedRunner::new(vec![transport_failure(28, "Operation timed out")]);
        let report = check_host(
            &mut runner,
            BrandKey::Neon,
            "navigator.example.invalid",
            "Neon Law",
            false,
            10,
        );
        assert_eq!(report.verdict, Verdict::Timeout);
    }

    #[test]
    fn untrusted_expired_or_wrong_san_certificates_fail_as_certificate_not_ready() {
        // 60 = SSL cert problem (untrusted/expired), 51 = peer cert cannot be
        // authenticated (name/SAN mismatch) — the two ways a real handshake
        // proves the certificate is not actually ready, distinct from a
        // plain network failure.
        for exit_code in [51, 60] {
            let mut runner = ScriptedRunner::new(vec![transport_failure(
                exit_code,
                "SSL certificate problem",
            )]);
            let report = check_host(
                &mut runner,
                BrandKey::Neon,
                "navigator.example.invalid",
                "Neon Law",
                false,
                10,
            );
            assert_eq!(
                report.verdict,
                Verdict::CertificateNotReady,
                "exit {exit_code}"
            );
        }
    }

    #[test]
    fn never_disables_tls_verification() {
        // The load-bearing negative: no `-k`/`--insecure` flag ever leaves
        // this module, for either check. A readiness check that turns off
        // verification to get past a certificate problem would defeat the
        // entire point of running it.
        let mut runner = ScriptedRunner::new(vec![
            ok_headers_and_body(200, r#"<meta property="og:site_name" content="Neon Law">"#),
            ok_headers_and_body(301, ""),
        ]);
        check_host(
            &mut runner,
            BrandKey::Neon,
            "navigator.example.invalid",
            "Neon Law",
            false,
            10,
        );
        check_apex_redirect(&mut runner, BrandKey::Neon, 10);
        for (_, args) in &runner.calls {
            assert!(
                !args.iter().any(|arg| arg == "-k" || arg == "--insecure"),
                "must never disable TLS verification: {args:?}"
            );
        }
    }

    #[test]
    fn a_correct_apex_redirect_is_ready() {
        let mut runner = ScriptedRunner::new(vec![CommandOutcome {
            exit_code: Some(0),
            stdout: format!(
                "HTTP/1.1 301 Moved Permanently\r\nlocation: https://{}/\r\n\r\n",
                BrandKey::Neon.canonical_host()
            ),
            stderr: String::new(),
        }]);
        let report = check_apex_redirect(&mut runner, BrandKey::Neon, 10);
        assert_eq!(report.verdict, Verdict::Ready);
    }

    #[test]
    fn a_redirect_to_the_wrong_host_fails() {
        let mut runner = ScriptedRunner::new(vec![CommandOutcome {
            exit_code: Some(0),
            stdout:
                "HTTP/1.1 301 Moved Permanently\r\nlocation: https://www.someone-else.com/\r\n\r\n"
                    .to_string(),
            stderr: String::new(),
        }]);
        let report = check_apex_redirect(&mut runner, BrandKey::Neon, 10);
        assert_eq!(report.verdict, Verdict::RedirectFailure);
    }

    #[test]
    fn a_missing_redirect_fails() {
        let mut runner = ScriptedRunner::new(vec![ok_headers_and_body(200, "no redirect here")]);
        let report = check_apex_redirect(&mut runner, BrandKey::Neon, 10);
        assert_eq!(report.verdict, Verdict::RedirectFailure);
    }

    /// One call per served host, then one apex redirect per live key among
    /// them, scripted in that order.
    fn ready_script(public_host: &str) -> Vec<CommandOutcome> {
        let staging = views::brand::is_staging_host(public_host);
        let targets = release_targets(public_host, staging);
        let mut outcomes: Vec<CommandOutcome> = targets
            .iter()
            .map(|(key, _)| {
                if staging {
                    return staging_home(303, "/auth/login");
                }
                let name = key
                    .resolve_branding(&views::brand::DEFAULT_BRANDING)
                    .firm
                    .site_name;
                ok_headers_and_body(200, &format!(r#"content="{name}" property="og:site_name""#))
            })
            .collect();
        outcomes.extend(
            targets
                .iter()
                .filter(|(key, _)| key.is_live() && key.apex().is_some())
                .map(|(key, _)| CommandOutcome {
                    exit_code: Some(0),
                    stdout: format!(
                        "HTTP/1.1 301 Moved Permanently\r\nlocation: https://{}/\r\n\r\n",
                        key.canonical_host()
                    ),
                    stderr: String::new(),
                }),
        );
        outcomes
    }

    #[test]
    fn run_with_checks_each_apex_on_the_environment_serving_its_host() {
        let mut staging_runner = ScriptedRunner::new(ready_script("www.neonlaw.com"));
        let staging_reports =
            run_with(&mut staging_runner, &ship_config_for("www.neonlaw.com"), 10);
        assert_eq!(
            staging_reports
                .iter()
                .map(|report| (report.name, report.verdict))
                .collect::<Vec<_>>(),
            [
                ("www.neonlaw.com", Verdict::Ready),
                ("neonlaw.com", Verdict::Ready)
            ]
        );

        let production = "www.guiebshook.com";
        let mut production_runner = ScriptedRunner::new(ready_script(production));
        let production_reports = run_with(&mut production_runner, &ship_config_for(production), 10);
        let live_apexes = release_targets(production, false)
            .iter()
            .filter(|(key, _)| key.is_live() && key.apex().is_some())
            .count();
        assert_eq!(
            production_reports.len(),
            release_targets(production, false).len() + live_apexes
        );
        assert!(production_reports
            .iter()
            .all(|report| report.verdict == Verdict::Ready));
        assert!(!production_reports
            .iter()
            .any(|report| report.name.contains("neonlaw.com")));
    }

    #[test]
    fn repeat_execution_is_a_pure_read_with_no_state_carried_between_runs() {
        // Running the whole check twice against an unchanged, all-ready
        // world must report the same thing both times — no memoization, no
        // retry state leaking across runs.
        let script = || ready_script("www.neonlaw.com");
        let cfg = ship_config_for("www.neonlaw.com");
        let mut first_runner = ScriptedRunner::new(script());
        let first = run_with(&mut first_runner, &cfg, 10);
        let mut second_runner = ScriptedRunner::new(script());
        let second = run_with(&mut second_runner, &cfg, 10);
        assert_eq!(
            first.iter().map(|r| r.verdict).collect::<Vec<_>>(),
            second.iter().map(|r| r.verdict).collect::<Vec<_>>(),
        );
    }

    /// The named row's checks run through the real `curl` on `PATH`; here a
    /// stand-in that never connects reports every host unreachable.
    #[test]
    fn a_named_deployment_runs_curl_for_every_host_and_fails_when_none_answer() {
        use std::os::unix::fs::PermissionsExt as _;
        let bin = tempfile::tempdir().expect("temp dir");
        let curl = bin.path().join("curl");
        std::fs::write(
            &curl,
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}/log'\necho 'could not resolve host' >&2\nexit 6\n",
                bin.path().display()
            ),
        )
        .expect("write curl");
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let previous = std::env::var_os("PATH");
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        let tree =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/deployment-tree");
        let outcome = run_for_deployment("example-deployment", Some(&tree), None, 3);
        match previous {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }
        let message = outcome.unwrap_err().to_string();
        assert!(
            message.contains("release-readiness checks failed for example-deployment"),
            "{message}"
        );
        assert!(message.contains("Unreachable"), "{message}");
        let log = std::fs::read_to_string(bin.path().join("log")).expect("curl ran");
        assert!(
            log.lines()
                .all(|line| line.starts_with("-sS --max-time 3 -D - ")),
            "{log}"
        );
        assert!(!log.contains("-k") && !log.contains("--insecure"), "{log}");
    }
}
