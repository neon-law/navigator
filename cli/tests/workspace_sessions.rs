use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use cli::credentials::{self, Credentials, HostCredential};
use serde_json::json;
use tokio::process::{Child, Command};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "synthetic-renewed-session";
const STAGING: &str = "www.neonlaw.com";
const NEW_HOST: &str = "new.example.test";

struct Workspace {
    temp: tempfile::TempDir,
    primary: MockServer,
    other: MockServer,
}

impl Workspace {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let primary = MockServer::start().await;
        let other = MockServer::start().await;
        // A firm's host answers an unauthenticated whoami with 401, not 404.
        for site in [&primary, &other] {
            Mock::given(path("/auth/cli/whoami"))
                .and(|request: &wiremock::Request| !request.headers.contains_key("authorization"))
                .respond_with(ResponseTemplate::new(401))
                .with_priority(u8::MAX)
                .mount(site)
                .await;
        }
        let now = chrono::Utc::now().timestamp();
        let mut sessions = Credentials::default();
        for (host, expiry) in [
            (primary.uri(), now - 1),
            (other.uri(), now + 3600),
            (credentials::base_url(STAGING), now + 3600),
        ] {
            sessions.set(host, credential(expiry));
        }
        credentials::save(&temp.path().join("credentials.json"), &sessions).unwrap();
        let workspace = Self {
            temp,
            primary,
            other,
        };
        workspace.manifest("first", &workspace.primary.uri());
        workspace.manifest("second", &format!("{}/", workspace.primary.uri()));
        workspace.manifest("third", &workspace.other.uri());
        let stage = workspace.temp.path().join("stage");
        std::fs::create_dir(&stage).unwrap();
        std::fs::write(stage.join("navigator.yaml"), format!("host: {STAGING}\n")).unwrap();

        for name in ["open", "xdg-open"] {
            let opener = workspace.temp.path().join(name);
            std::fs::write(
                &opener,
                "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"$TEST_BROWSER_LOG\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        workspace
    }

    fn root(&self) -> PathBuf {
        self.temp.path().join("home/Navigator")
    }

    fn manifest(&self, name: &str, host: &str) {
        let checkout = self.root().join(name);
        std::fs::create_dir_all(&checkout).unwrap();
        write_manifest(&checkout, name, host);
    }

    fn browser_log(&self) -> PathBuf {
        self.temp.path().join("browser.log")
    }

    fn spawn(
        &self,
        release: bool,
        dry_run: bool,
        interactive: bool,
    ) -> (Child, Option<std::os::fd::OwnedFd>) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_navigator"));
        if release {
            command
                .args(["release", "review", "--tag", "26.12.3", "--staging-project"])
                .arg(self.temp.path().join("stage"));
        } else {
            command.args(["sync", "--host", &self.primary.uri()]);
        }
        self.spawn_command(command, dry_run, interactive)
    }

    fn spawn_command(
        &self,
        mut command: Command,
        dry_run: bool,
        interactive: bool,
    ) -> (Child, Option<std::os::fd::OwnedFd>) {
        // Only the home folder selects the workspace.
        command.env("HOME", self.temp.path().join("home")).env(
            "NAVIGATOR_WORKSPACE_ROOT",
            self.temp.path().join("elsewhere"),
        );
        if dry_run {
            command.arg("--dry-run");
        }
        command.stdin(Stdio::null());
        let terminal = interactive.then(|| {
            let terminal = nix::pty::openpty(None, None).unwrap();
            command.stdin(Stdio::from(terminal.slave));
            terminal.master
        });
        let path = std::env::var_os("PATH").unwrap_or_default();
        command
            .env(
                "PATH",
                std::env::join_paths(
                    std::iter::once(self.temp.path().to_path_buf())
                        .chain(std::env::split_paths(&path)),
                )
                .unwrap(),
            )
            .env(
                "NAVIGATOR_CREDENTIALS_FILE",
                self.temp.path().join("credentials.json"),
            )
            .env("TEST_BROWSER_LOG", self.browser_log())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        (command.spawn().unwrap(), terminal)
    }

    async fn callback(&self, response: (&str, &str)) {
        let start = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(log) = std::fs::read_to_string(self.browser_log()) {
                    if let Some(url) = log.lines().next() {
                        break url::Url::parse(url).unwrap();
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the expired host opens a browser");
        assert_eq!(start.origin().ascii_serialization(), self.primary.uri());
        let params: std::collections::HashMap<_, _> = start.query_pairs().collect();
        reqwest::Client::new()
            .get(params["redirect"].as_ref())
            .query(&[("state", params["state"].as_ref()), response])
            .send()
            .await
            .unwrap();
    }
}

fn write_manifest(dir: &Path, name: &str, host: &str) {
    std::fs::write(
        dir.join("navigator.yaml"),
        format!("project: {{name: {name}, host: '{host}'}}\n"),
    )
    .unwrap();
}

fn credential(expires_at: i64) -> HostCredential {
    HostCredential {
        token: "synthetic-stored-session".into(),
        person_email: Some("lawyer@example.com".into()),
        role: Some("lawyer".into()),
        expires_at,
    }
}

async fn finish(child: Child) -> Output {
    tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("Navigator exits after preflight")
        .unwrap()
}

#[tokio::test]
async fn interactive_workspace_commands_renew_a_shared_host_once_before_work() {
    for release in [false, true] {
        let workspace = Workspace::new().await;
        Mock::given(method("GET"))
            .and(path("/auth/cli/whoami"))
            .and(header("authorization", format!("Bearer {TOKEN}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "email": "lawyer@example.com",
                "role": "lawyer",
                "exp": chrono::Utc::now().timestamp() + 3600
            })))
            .expect(1)
            .mount(&workspace.primary)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .and(header("authorization", format!("Bearer {TOKEN}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(u64::from(!release))
            .mount(&workspace.primary)
            .await;
        for site in [&workspace.primary, &workspace.other] {
            Mock::given(method("GET"))
                .and(path("/app/api/firm-libraries"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .mount(site)
                .await;
        }
        let (child, _terminal) = workspace.spawn(release, false, true);
        workspace.callback(("token", TOKEN)).await;
        let output = finish(child).await;
        let stderr = String::from_utf8(output.stderr).unwrap();
        if release {
            assert!(!output.status.success());
            assert!(stderr.contains("manifest needs a Project code"), "{stderr}");
        } else {
            assert!(output.status.success(), "{stderr}");
            assert!(workspace.root().join("AGENTS.md").is_file());
        }
        assert_eq!(
            std::fs::read_to_string(workspace.browser_log())
                .unwrap()
                .lines()
                .count(),
            1
        );
        let saved = credentials::load(&workspace.temp.path().join("credentials.json")).unwrap();
        assert_eq!(saved.get(&workspace.primary.uri()).unwrap().token, TOKEN);
    }
}

#[tokio::test]
async fn automatic_renewal_refuses_to_replace_the_saved_account() {
    let workspace = Workspace::new().await;
    let stored = workspace.temp.path().join("credentials.json");
    let before = std::fs::read(&stored).unwrap();
    Mock::given(method("GET"))
        .and(path("/auth/cli/whoami"))
        .and(header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "email": "other@example.com",
            "role": "lawyer",
            "exp": chrono::Utc::now().timestamp() + 3600
        })))
        .expect(1)
        .mount(&workspace.primary)
        .await;
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(0)
        .mount(&workspace.primary)
        .await;

    let (child, _terminal) = workspace.spawn(false, false, true);
    workspace.callback(("token", TOKEN)).await;
    let output = finish(child).await;
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success());
    assert!(stderr.contains("other@example.com (lawyer)"), "{stderr}");
    assert!(stderr.contains("account or role changed"), "{stderr}");
    assert_eq!(std::fs::read(stored).unwrap(), before);
}

#[tokio::test]
async fn fleet_bump_completes_site_logins_before_invoking_any_forge_helper() {
    let workspace = Workspace::new().await;
    let file = workspace.temp.path().join("credentials.json");
    let mut saved = credentials::load(&file).unwrap();
    for host in [workspace.other.uri(), credentials::base_url(STAGING)] {
        saved.set(host, credential(chrono::Utc::now().timestamp() + 7200));
    }
    credentials::save(&file, &saved).unwrap();
    let canary = workspace.root().join("canary");
    workspace.manifest("canary", STAGING);
    for args in [
        vec!["init", "-q"],
        vec![
            "remote",
            "add",
            "origin",
            "https://forge.example.test/firm/canary.git",
        ],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&canary)
            .status()
            .unwrap()
            .success());
    }
    let helper_log = workspace.temp.path().join("git-helper.log");
    let spawn = |dry_run, interactive| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_navigator"));
        cmd.args([
            "sync",
            "--bump",
            env!("CARGO_PKG_VERSION"),
            "--staging-project",
        ])
        .arg(&canary)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "credential.helper")
        .env(
            "GIT_CONFIG_VALUE_0",
            r#"!echo called >> "$TEST_HELPER_LOG" #"#,
        )
        .env("TEST_HELPER_LOG", &helper_log);
        workspace.spawn_command(cmd, dry_run, interactive)
    };
    for (dry_run, interactive) in [(false, false), (true, true), (false, true)] {
        let (child, _terminal) = spawn(dry_run, interactive);
        if !dry_run && interactive {
            workspace.callback(("error", "access_denied")).await;
        }
        let output = finish(child).await;
        assert!(!output.status.success());
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["ready"], false);
        assert!(report["sessions"][workspace.primary.uri()]["login"].is_string());
        assert!(report["forgejo_credentials"]["https://forge.example.test"]["fix"].is_string());
        assert!(!helper_log.exists());
    }
    saved.set(
        workspace.primary.uri(),
        credential(chrono::Utc::now().timestamp() + 7200),
    );
    credentials::save(&file, &saved).unwrap();
    let mut plan_id = None;
    for _ in 0..2 {
        let (child, _terminal) = spawn(true, true);
        let preview = finish(child).await;
        assert!(!preview.status.success());
        let plan: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
        assert_eq!(plan["ready"], false);
        assert!(plan["forgejo_credentials"]["https://forge.example.test"]["fix"].is_string());
        assert_eq!(plan["projects"]["canary"]["status"], "held");
        let id = plan["id"].as_str().unwrap().to_owned();
        if let Some(previous) = plan_id.replace(id.clone()) {
            assert_eq!(previous, id);
        }
        assert!(!helper_log.exists());
    }
    let (child, _terminal) = spawn(false, false);
    assert!(!finish(child).await.status.success());
    assert_eq!(
        std::fs::read_to_string(helper_log).unwrap().lines().count(),
        1
    );
}

/// The preflight reads the checkouts in `~/Navigator` without asking a
/// deployment where they are.
#[tokio::test]
async fn an_expired_session_still_resolves_to_the_home_workspace() {
    let workspace = Workspace::new().await;
    workspace.manifest("home-only", NEW_HOST);
    let (child, _terminal) = workspace.spawn(false, true, false);
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("session expired"), "{stderr}");
    assert!(stderr.contains(NEW_HOST), "{stderr}");
    assert!(!workspace.temp.path().join("elsewhere").exists());
}

#[tokio::test]
async fn blocked_workspaces_report_all_hosts_without_changing_files() {
    for release in [false, true] {
        let workspace = Workspace::new().await;
        let credentials_file = workspace.temp.path().join("credentials.json");
        let mut sessions = credentials::load(&credentials_file).unwrap();
        sessions.set(
            credentials::base_url(STAGING),
            credential(chrono::Utc::now().timestamp() + 60),
        );
        credentials::save(&credentials_file, &sessions).unwrap();
        let original_credentials = std::fs::read(&credentials_file).unwrap();

        let (child, _terminal) = workspace.spawn(release, false, false);
        let first = finish(child).await;
        assert!(!first.status.success());
        let first_err = String::from_utf8(first.stderr).unwrap();
        assert!(first_err.contains("session expired"), "{first_err}");
        assert!(!first_err.contains(NEW_HOST));
        assert_eq!(
            first_err.contains("session expires within five minutes"),
            release
        );
        assert_eq!(first_err.contains(STAGING), release);
        workspace.manifest("new-project", NEW_HOST);
        for (dry_run, interactive) in [(false, false), (true, true), (false, true)] {
            let (child, _terminal) = workspace.spawn(release, dry_run, interactive);
            let canceled = interactive && !dry_run;
            if canceled {
                workspace.callback(("error", "access_denied")).await;
            }
            let output = finish(child).await;
            assert!(!output.status.success());
            let stderr = String::from_utf8(output.stderr).unwrap();
            for host in [workspace.primary.uri(), credentials::base_url(NEW_HOST)] {
                assert!(
                    stderr.contains(&format!("navigator site login --host {host}")),
                    "{stderr}"
                );
            }
            assert!(!stderr.contains(&format!(
                "navigator site login --host {}",
                workspace.other.uri()
            )));
            assert!(!workspace.root().join("AGENTS.md").exists());
            assert_eq!(
                std::fs::read(&credentials_file).unwrap(),
                original_credentials
            );
            assert!(!stderr.contains("manifest needs a Project code"));
            // Only the firm-host check before sign-in reaches the deployment.
            assert!(workspace
                .primary
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|request| request.url.path() == "/auth/cli/whoami"
                    && !request.headers.contains_key("authorization")));
            assert_eq!(workspace.browser_log().exists(), canceled);
        }
    }
}

/// A folder below a file cannot be inspected, so no session is asked about it.
#[tokio::test]
async fn a_workspace_that_cannot_be_inspected_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("file"), "synthetic").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_navigator"))
        .args(["sync", "--host", "https://site.example.test"])
        .env("HOME", temp.path().join("file"))
        .env("PATH", temp.path())
        .env(
            "NAVIGATOR_CREDENTIALS_FILE",
            temp.path().join("credentials.json"),
        )
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Not a directory"), "{stderr}");
}

/// A site that takes no command-line sign-in opens no browser; its session is
/// still reported as the one to renew.
#[tokio::test]
async fn a_site_without_command_line_sign_in_is_reported() {
    let workspace = Workspace::new().await;
    Mock::given(path("/auth/cli/whoami"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&workspace.primary)
        .await;
    let (child, _terminal) = workspace.spawn(false, false, true);
    let output = finish(child).await;
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success());
    assert!(
        stderr.contains("Navigator sessions still need attention"),
        "{stderr}"
    );
    assert!(stderr.contains("Navigator sign-in for"), "{stderr}");
    assert!(!workspace.browser_log().exists());
}
