//! `navigator project import-source` and `navigator project scaffold
//! --resume/--no-repository` as processes against a fake deployment. The
//! stored login is process-global configuration, so these run the binary
//! rather than mutating the test process's environment.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command as StdCommand, Output};

use assert_cmd::Command;
use tempfile::TempDir;
use uuid::Uuid;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

#[path = "support/terminal.rs"]
mod terminal;

const CODE: &str = "sample-import";

fn credentials(dir: &TempDir, host: &str, person_email: Option<&str>) -> std::path::PathBuf {
    let path = dir.path().join("navigator.json");
    fs::write(
        &path,
        serde_json::to_vec(&serde_json::json!({
            "hosts": {
                host: {
                    "token": "test-token",
                    "person_email": person_email,
                    "role": "admin",
                    "expires_at": i64::MAX
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    path
}

fn command(credentials: &Path) -> Command {
    Command::from_std(navigator_command(credentials))
}

fn navigator_command(credentials: &Path) -> StdCommand {
    let mut command = StdCommand::new(env!("CARGO_BIN_EXE_navigator"));
    command.env_remove("GITHUB_REPOSITORY");
    command.env_remove("GITHUB_TOKEN");
    command.env_remove("NAVIGATOR_GITHUB_TOKEN");
    // A developer's shell may name their real workspace.
    command.env_remove("NAVIGATOR_WORKSPACE_ROOT");
    command.env("NAVIGATOR_CREDENTIALS_FILE", credentials);
    command
}

fn git(dir: &Path, args: &[&str]) {
    assert!(std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

fn checkout() -> TempDir {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "--quiet"]);
    fs::write(dir.path().join("navigator.yaml"), "version: 1\n").unwrap();
    fs::write(dir.path().join("README.md"), "# Synthetic matter\n").unwrap();
    dir
}

async fn mount_projects(server: &MockServer, project_id: Uuid) {
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "id": project_id, "code": CODE, "firm_id":"00000000-0000-0000-0000-000000000001", "brand":"sample" }
        ])))
        .mount(server)
        .await;
}

async fn mount_handles(
    server: &MockServer,
    project_id: Uuid,
    client_dri: &str,
    repository_url: Option<&str>,
) {
    Mock::given(method("GET"))
        .and(path(format!("/app/api/project-surfaces/{project_id}")))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "code": CODE,
            "repository_url": repository_url,
            "lawyer_dri": ["lawyer@example.com"],
            "client_dri": [client_dri],
            "private_slack_channel": null,
            "private_notion_page": null
        })))
        .mount(server)
        .await;
}

/// The signed-in lawyer's own shared drive under `home`.
fn own_drive(home: &TempDir) -> std::path::PathBuf {
    home.path().join(
        "Library/CloudStorage/GoogleDrive-lawyer@example.com/Shared drives/lawyer@example.com",
    )
}

/// No Firm names a shared folder, so every Project uses the lawyer's own drive.
async fn mount_no_shared_folders(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/app/api/firm-libraries"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(server)
        .await;
}

async fn mount_import(server: &MockServer, project_id: Uuid, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path(format!(
            "/app/api/projects/{project_id}/source-imports"
        )))
        .and(header("authorization", "Bearer test-token"))
        .and(header("content-type", "application/zip"))
        .respond_with(response)
        .mount(server)
        .await;
}

struct Run {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(command: &mut Command) -> Run {
    run_result(&command.output().unwrap())
}

fn run_result(output: &Output) -> Run {
    Run {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn import(credentials: &Path, host: &str, dir: &Path, extra: &[&str]) -> Run {
    run(command(credentials)
        .args(["project", "import-source", CODE, "--host", host, "--dir"])
        .arg(dir)
        .args(extra))
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_uses_the_signed_in_lawyers_own_drive_from_any_directory() {
    let server = MockServer::start().await;
    let host = server.uri();
    let home = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    let login = credentials(&home, &host, Some("lawyer@example.com"));
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .expect(2)
        .mount(&server)
        .await;
    mount_no_shared_folders(&server).await;

    let sync = || {
        let mut cmd = command(&login);
        cmd.current_dir(cwd.path())
            .env("HOME", home.path())
            .args(["sync", "--host", &host]);
        cmd
    };
    let drive = own_drive(&home);
    fs::create_dir_all(&drive).unwrap();
    sync().arg("--dry-run").assert().success();
    assert_eq!(fs::read_dir(&drive).unwrap().count(), 0);
    sync().assert().success();
    assert!(fs::read_dir(&drive).unwrap().count() > 0);
    assert!(!home.path().join("Navigator").exists());
    assert_eq!(fs::read_dir(cwd.path()).unwrap().count(), 0);
}

#[test]
fn source_sync_dry_run_selects_the_same_workspace_and_a_signed_out_one_asks_for_sign_in() {
    let home = TempDir::new().unwrap();
    let expected = own_drive(&home);
    fs::create_dir_all(&expected).unwrap();
    let source = |login: &Path| {
        run(command(login)
            .env("HOME", home.path())
            .args(["sync", "--source", "--dry-run"]))
    };
    let signed_out = source(&home.path().join("signed-out.json"));
    assert!(!signed_out.success);
    assert!(signed_out.stderr.contains("site login"));
    let login = credentials(&home, "https://example.test", Some("lawyer@example.com"));
    let result = source(&login);
    assert!(result.success, "{}", result.stderr);
    assert!(result
        .stdout
        .contains(expected.join("Navigator").to_str().unwrap()));
    assert!(!expected.join("Navigator").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn import_source_uploads_the_canonical_zip_under_a_tree_derived_key() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    let project_id = Uuid::now_v7();
    mount_projects(&server, project_id).await;
    mount_import(
        &server,
        project_id,
        ResponseTemplate::new(202).set_body_json(serde_json::json!({"id": "import-1"})),
    )
    .await;
    let checkout = checkout();

    let first = import(&credentials, &host, checkout.path(), &[]);
    assert!(first.success, "{}", first.stderr);
    assert!(
        first
            .stdout
            .contains("Source import import-1 recorded (2 files"),
        "{}",
        first.stdout
    );
    let second = import(&credentials, &host, checkout.path(), &[]);
    assert!(second.success, "{}", second.stderr);

    let keys: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.method.as_str() == "POST")
        .map(operation_key)
        .collect();
    assert_eq!(keys.len(), 2);
    assert!(keys[0].starts_with(&format!("{CODE}-")), "{keys:?}");
    assert_eq!(
        keys[0], keys[1],
        "rerunning the same tree joins the same import"
    );
}

fn operation_key(request: &Request) -> String {
    request
        .url
        .query_pairs()
        .find(|(key, _)| key == "operation_key")
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn import_source_waits_for_the_commit_under_an_explicit_key() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    let project_id = Uuid::now_v7();
    mount_projects(&server, project_id).await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/app/api/projects/{project_id}/source-imports"
        )))
        .and(query_param("operation_key", "retry-7"))
        .respond_with(
            ResponseTemplate::new(202).set_body_json(serde_json::json!({"id": "import-7"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/app/api/projects/{project_id}/source-imports/import-7"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": "committed",
            "commit_sha": "0123abcd",
            "repository_url": "https://forge.example.test/firm/sample-import"
        })))
        .mount(&server)
        .await;
    let checkout = checkout();

    let waited = import(
        &credentials,
        &host,
        checkout.path(),
        &["--operation-key", "retry-7", "--wait"],
    );
    assert!(waited.success, "{}", waited.stderr);
    assert!(
        waited
            .stdout
            .contains("Committed 0123abcd to https://forge.example.test/firm/sample-import."),
        "{}",
        waited.stdout
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn import_source_surfaces_a_refusal_found_while_waiting() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    let project_id = Uuid::now_v7();
    mount_projects(&server, project_id).await;
    mount_import(
        &server,
        project_id,
        ResponseTemplate::new(202).set_body_json(serde_json::json!({"id": "import-9"})),
    )
    .await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/app/api/projects/{project_id}/source-imports/import-9"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": "refused",
            "last_error": "repository already has commits"
        })))
        .mount(&server)
        .await;
    let checkout = checkout();

    let refused = import(&credentials, &host, checkout.path(), &["--wait"]);
    assert_eq!(refused.code, Some(2));
    assert!(
        refused
            .stderr
            .contains("source import refused: repository already has commits"),
        "{}",
        refused.stderr
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn import_source_treats_an_initialized_source_as_done() {
    for (error, expected) in [("source_already_initialized", "already initialized")] {
        let server = MockServer::start().await;
        let host = server.uri();
        let login = TempDir::new().unwrap();
        let credentials = credentials(&login, &host, Some("lawyer@example.com"));
        let project_id = Uuid::now_v7();
        mount_projects(&server, project_id).await;
        mount_import(
            &server,
            project_id,
            ResponseTemplate::new(409).set_body_json(serde_json::json!({"error": error})),
        )
        .await;
        let checkout = checkout();

        let outcome = import(&credentials, &host, checkout.path(), &["--wait"]);
        assert!(outcome.success, "{error}: {}", outcome.stderr);
        assert!(outcome.stdout.contains(expected), "{}", outcome.stdout);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn import_source_quotes_the_servers_refusal_and_exits_two() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    let project_id = Uuid::now_v7();
    mount_projects(&server, project_id).await;
    mount_import(
        &server,
        project_id,
        ResponseTemplate::new(422).set_body_json(serde_json::json!({
            "error": "invalid_source",
            "detail": "documents/ holds legal bytes"
        })),
    )
    .await;
    let checkout = checkout();

    let refused = import(&credentials, &host, checkout.path(), &[]);
    assert_eq!(refused.code, Some(2));
    assert!(
        refused.stderr.contains("documents/ holds legal bytes"),
        "{}",
        refused.stderr
    );
}

#[test]
fn import_source_refuses_a_directory_that_is_not_a_checkout_before_any_request() {
    let login = TempDir::new().unwrap();
    // No deployment answers here; the refusal must come first.
    let credentials = credentials(&login, "http://127.0.0.1:9", None);
    let plain = TempDir::new().unwrap();
    fs::write(plain.path().join("navigator.yaml"), "version: 1\n").unwrap();

    let refused = import(&credentials, "http://127.0.0.1:9", plain.path(), &[]);
    assert_eq!(refused.code, Some(2));
    assert!(
        refused.stderr.contains("is not a Git checkout"),
        "{}",
        refused.stderr
    );
}

fn scaffold(credentials: &Path, host: &str, dir: &Path, extra: &[&str]) -> Run {
    run(command(credentials)
        .args(["project", "scaffold", "--host", host, "--dir"])
        .arg(dir)
        .args(extra))
}

/// Resume an interrupted open into an empty directory: the tree is rebuilt
/// from the live client contact and no repository is requested.
fn prepare_scaffold(credentials: &Path, host: &str, dir: &Path) {
    let rebuilt = scaffold(
        credentials,
        host,
        dir,
        &["--resume", CODE, "--no-repository"],
    );
    assert!(rebuilt.success, "{}", rebuilt.stderr);
    assert!(
        rebuilt
            .stderr
            .contains("deployment host is missing from the Brand registry"),
        "{}",
        rebuilt.stderr
    );
    let manifest = fs::read_to_string(dir.join("navigator.yaml")).unwrap();
    assert!(manifest.contains("firm: 00000000-0000-0000-0000-000000000001"));
    assert!(manifest.contains("brand: sample"));
    assert!(manifest.contains("host: 127.0.0.1"), "{manifest}");
    assert!(
        manifest.contains("client_dri: client@example.com"),
        "{manifest}"
    );
}

async fn mount_reconcile(server: &MockServer, project_id: Uuid, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path(format!("/app/api/project-surfaces/{project_id}")))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(response)
        .mount(server)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)]
async fn resume_imports_before_attempting_the_work_checkout_and_reports_a_retry() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    let project_id = Uuid::now_v7();
    mount_projects(&server, project_id).await;
    mount_no_shared_folders(&server).await;
    mount_handles(&server, project_id, "client@example.com", None).await;
    let parent = TempDir::new().unwrap();
    let dir = parent.path().join("sample-import");

    // An interrupted open, resumed without a repository: the tree is written
    // with the lawyer from the login, and no provisioning door is called.
    prepare_scaffold(&credentials, &host, &dir);
    let local = scaffold(
        &credentials,
        &host,
        &dir,
        &["--resume", CODE, "--no-repository"],
    );
    assert!(local.success, "{}", local.stderr);
    assert!(
        local.stdout.contains("stays repository-less"),
        "{}",
        local.stdout
    );
    let manifest = fs::read_to_string(dir.join("navigator.yaml")).unwrap();
    assert!(manifest.contains(&format!("name: {CODE}")), "{manifest}");
    assert!(
        manifest.contains("lawyer_dri: lawyer@example.com"),
        "{manifest}"
    );
    assert!(dir.join(".git").exists());
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method.as_str() == "GET"));

    // Resuming in the existing scaffold repairs nothing, then provisions the
    // repository and sends the tree as the first commit.
    mount_reconcile(
        &server,
        project_id,
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "code": CODE,
            "documents_prefix": format!("projects/{CODE}/documents"),
            "drive_folder_id": null,
            "drive_status": "skipped",
            "drive_detail": "Drive is disabled on this deployment",
            "repository_url": "https://forge.example.test/firm/sample-import",
            "repository_status": "created",
            "repository_detail": "created on the firm forge"
        })),
    )
    .await;
    mount_import(
        &server,
        project_id,
        ResponseTemplate::new(202).set_body_json(serde_json::json!({"id": "import-3"})),
    )
    .await;
    let repository = "https://forge.example.test/firm/sample-import";
    Mock::given(method("GET"))
        .and(path(format!(
            "/app/api/projects/{project_id}/source-imports/import-3"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "state": "committed", "commit_sha": "fixture-commit", "repository_url": repository
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                "id": project_id, "code": CODE, "status": "pitch", "repository_url": repository,
                "firm_id":"00000000-0000-0000-0000-000000000001", "brand":"sample"
            }])),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/app/api/projects/{project_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "repository_remotes": {"origin": repository}
        })))
        .expect(1)
        .mount(&server)
        .await;
    // The process boundary records the clone attempt and refuses it without contacting a forge.
    let bin = login.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let jj = bin.join("jj");
    fs::write(
        &jj,
        r#"#!/bin/sh
{ pwd; printf '%s\n' "$@"; } > "$NAVIGATOR_TEST_JJ_LOG"
exit 7
"#,
    )
    .unwrap();
    fs::set_permissions(&jj, fs::Permissions::from_mode(0o700)).unwrap();
    let attempted = login.path().join("checkout-attempt.txt");
    let drive = own_drive(&login);
    fs::create_dir_all(&drive).unwrap();
    let provisioned = run(command(&credentials)
        .args(["project", "scaffold", "--host", &host, "--dir"])
        .arg(&dir)
        .args(["--resume", CODE])
        .env("HOME", login.path())
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("NAVIGATOR_TEST_JJ_LOG", &attempted));
    assert!(!provisioned.success);
    assert!(
        provisioned.stderr.contains("checkout setup is incomplete"),
        "{}",
        provisioned.stderr
    );
    assert!(
        provisioned.stderr.contains("retry navigator sync"),
        "{}",
        provisioned.stderr
    );
    let attempted = fs::read_to_string(&attempted).unwrap_or_else(|error| {
        panic!(
            "jj clone was not attempted ({error}); stdout: {}; stderr: {}",
            provisioned.stdout, provisioned.stderr
        )
    });
    assert!(attempted.contains(repository), "{attempted}");
    assert!(
        attempted.contains("git\nclone\n--colocate\n--branch\nmain\n--\n"),
        "{attempted}"
    );
    let root = drive.canonicalize().unwrap();
    assert!(
        attempted.starts_with(root.to_str().unwrap()),
        "expected {}, got {attempted}",
        root.display()
    );
    assert!(!drive.join(CODE).exists());
    for expected in [
        "repository: Created (https://forge.example.test/firm/sample-import)",
        "repository detail: created on the firm forge",
        "drive: Skipped",
        "Source import import-3 recorded",
    ] {
        assert!(
            provisioned.stdout.contains(expected),
            "missing {expected:?} in {}",
            provisioned.stdout
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_reports_a_provisioning_failure_with_the_retry_command() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    let project_id = Uuid::now_v7();
    mount_projects(&server, project_id).await;
    mount_handles(&server, project_id, "client@example.com", None).await;
    mount_reconcile(
        &server,
        project_id,
        ResponseTemplate::new(403).set_body_string("This endpoint requires the admin tier."),
    )
    .await;
    let parent = TempDir::new().unwrap();
    let dir = parent.path().join("sample-import");
    prepare_scaffold(&credentials, &host, &dir);

    let failed = scaffold(&credentials, &host, &dir, &["--resume", CODE]);
    assert_eq!(failed.code, Some(2));
    assert!(
        failed
            .stderr
            .contains(&format!("navigator project scaffold --resume {CODE}")),
        "{}",
        failed.stderr
    );
    assert!(
        dir.join("navigator.yaml").exists(),
        "the tree survives a failed provision"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_refuses_a_project_the_deployment_does_not_list() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    mount_projects(&server, Uuid::now_v7()).await;
    let parent = TempDir::new().unwrap();
    let dir = parent.path().join("other");

    let refused = scaffold(
        &credentials,
        &host,
        &dir,
        &[
            "--resume",
            "other-matter",
            "--client-email",
            "client@example.com",
        ],
    );
    assert_eq!(refused.code, Some(2));
    assert!(
        refused.stderr.contains("is not open on this deployment"),
        "{}",
        refused.stderr
    );
    assert!(!dir.exists(), "nothing is written for an unknown Project");

    let invalid = scaffold(&credentials, &host, &dir, &["--resume", "Not A Code"]);
    assert_eq!(invalid.code, Some(2));
    assert!(
        invalid.stderr.contains("invalid immutable Project code"),
        "{}",
        invalid.stderr
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_needs_a_login_that_names_the_lawyer() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, None);
    let project_id = Uuid::now_v7();
    mount_projects(&server, project_id).await;
    mount_handles(&server, project_id, "client@example.com", None).await;
    let parent = TempDir::new().unwrap();
    let dir = parent.path().join("sample-import");

    let refused = scaffold(
        &credentials,
        &host,
        &dir,
        &[
            "--resume",
            CODE,
            "--no-repository",
            "--client-email",
            "client@example.com",
        ],
    );
    assert_eq!(refused.code, Some(2));
    assert!(
        refused.stderr.contains("no lawyer identity"),
        "{}",
        refused.stderr
    );
}

fn scaffold_at_terminal(
    credentials: &Path,
    host: &str,
    dir: &Path,
    extra: &[&str],
    answers: &str,
) -> Run {
    run_result(&terminal::output(
        navigator_command(credentials)
            .args(["project", "scaffold", "--host", host, "--dir"])
            .arg(dir)
            .args(extra),
        answers,
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_scaffold_cancels_without_attestation_and_refuses_a_taken_code() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    mount_projects(&server, Uuid::now_v7()).await;
    let parent = TempDir::new().unwrap();
    let dir = parent.path().join("fresh");

    let refused = scaffold_at_terminal(
        &credentials,
        &host,
        &dir,
        &["--client-email", "pat@example.com"],
        "Synthetic Matter\nfresh-matter\nPat Example\npat@example.com\n\nNevada\nno\n",
    );
    assert_eq!(refused.code, Some(2));
    assert!(refused.stderr.contains("--client-email requires --resume"));
    assert!(!dir.exists());

    let cancelled = scaffold_at_terminal(
        &credentials,
        &host,
        &dir,
        &[],
        "Synthetic Matter\nfresh-matter\nPat Example\npat@example.com\n\nNevada\nno\n",
    );
    assert!(cancelled.success, "{}", cancelled.stderr);
    assert!(
        cancelled.stderr.contains("cancelled before writes"),
        "{}",
        cancelled.stderr
    );
    assert!(!dir.exists());

    let taken = scaffold_at_terminal(
        &credentials,
        &host,
        &dir,
        &[],
        &format!("Synthetic Matter\n{CODE}\nPat Example\npat@example.com\nExample LLC\nyes\n"),
    );
    assert_eq!(taken.code, Some(2));
    assert!(
        taken.stderr.contains(&format!("use --resume {CODE}")),
        "{}",
        taken.stderr
    );
    assert!(!dir.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_refuses_a_visible_project_without_an_owning_firm() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    let project_id = Uuid::now_v7();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "id": project_id, "code": CODE, "firm_id": null, "brand": "sample" }
        ])))
        .mount(&server)
        .await;
    mount_handles(&server, project_id, "client@example.com", None).await;

    let parent = TempDir::new().unwrap();
    let result = scaffold(
        &credentials,
        &host,
        &parent.path().join(CODE),
        &[
            "--resume",
            CODE,
            "--no-repository",
            "--client-email",
            "client@example.com",
        ],
    );
    assert_eq!(result.code, Some(2));
    assert!(
        result.stderr.contains("opened Project has no owning Firm"),
        "{}",
        result.stderr
    );
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method.as_str() == "GET"));
}

#[test]
fn a_fresh_scaffold_without_a_terminal_explains_the_headless_path() {
    let parent = TempDir::new().unwrap();
    let dir = parent.path().join("fresh");
    let credentials = parent.path().join("missing-credentials.json");
    let host = "http://127.0.0.1:9";

    for extra in [&[][..], &["--client-email", "client@example.com"][..]] {
        let refused = scaffold(&credentials, host, &dir, extra);
        assert_eq!(refused.code, Some(2));
        assert!(
            refused.stderr.contains("requires a terminal"),
            "{}",
            refused.stderr
        );
        assert!(
            refused.stderr.contains("project create"),
            "{}",
            refused.stderr
        );
        assert!(
            refused.stderr.contains("project scaffold --resume <code>"),
            "{}",
            refused.stderr
        );
        assert!(!dir.exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_writes_the_live_client_contact_and_sets_origin() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials = credentials(&login, &host, Some("lawyer@example.com"));
    let project_id = Uuid::now_v7();
    let repository = "https://github.com/example/sample-import";
    mount_projects(&server, project_id).await;
    mount_handles(&server, project_id, "live@example.com", Some(repository)).await;
    let parent = TempDir::new().unwrap();
    let dir = parent.path().join(CODE);

    let wrong = scaffold(
        &credentials,
        &host,
        &dir,
        &[
            "--resume",
            CODE,
            "--no-repository",
            "--client-email",
            "other@example.com",
        ],
    );
    assert_eq!(wrong.code, Some(2));
    assert!(
        wrong.stderr.contains("not a client DRI"),
        "{}",
        wrong.stderr
    );
    assert!(
        !dir.join("navigator.yaml").exists(),
        "a mismatched contact is not written"
    );

    let rebuilt = scaffold(
        &credentials,
        &host,
        &dir,
        &["--resume", CODE, "--no-repository"],
    );
    assert!(rebuilt.success, "{}", rebuilt.stderr);
    let manifest = fs::read_to_string(dir.join("navigator.yaml")).unwrap();
    assert!(
        manifest.contains("client_dri: live@example.com"),
        "{manifest}"
    );
    assert!(!manifest.contains("other@example.com"), "{manifest}");
    let origin = std::process::Command::new("git")
        .args(["config", "--local", "--get", "remote.origin.url"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(origin.stdout).unwrap().trim(), repository);
    let pushurl = std::process::Command::new("git")
        .args(["config", "--local", "--get", "remote.origin.pushurl"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(pushurl.stdout).unwrap().trim(),
        repository
    );
    assert!(
        rebuilt.stdout.contains(&format!("origin: {repository}")),
        "{}",
        rebuilt.stdout
    );
}
