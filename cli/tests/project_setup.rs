//! Actual `navigator project setup` outcomes through the authenticated HTTP
//! doors. The CLI is intentionally tested as a process: a unit test of the
//! composition would not prove clap parsing, stored-login resolution, or
//! exit-code behavior.

use std::fs;
use std::process::Command as StdCommand;

use assert_cmd::{assert::OutputAssertExt, Command};
use serde_json::Value;
use tempfile::TempDir;
use uuid::Uuid;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[path = "support/terminal.rs"]
mod terminal;

fn credentials(dir: &TempDir, host: &str) -> std::path::PathBuf {
    let path = dir.path().join("navigator.json");
    fs::write(
        &path,
        serde_json::to_vec(&serde_json::json!({
            "hosts": {
                host: {
                    "token": "test-token",
                    "person_email": "admin@example.com",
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

async fn mount_setup_doors(
    server: &MockServer,
    project_id: Uuid,
    code: &str,
    integration_outcomes: [(&str, &str); 3],
) {
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "id": project_id, "code": code }
        ])))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/app/api/project-surfaces/{project_id}")))
        .and(header("authorization", "Bearer test-token"))
        .and(header("content-length", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "code": code,
            "documents_prefix": format!("projects/{code}/documents"),
            "drive_folder_id": "drive-1",
            "drive_status": "created",
            "repository_url": "https://forge.example/firm/acme",
            "repository_status": "present"
        })))
        .mount(server)
        .await;
    for (provider, outcome) in integration_outcomes {
        Mock::given(method("POST"))
            .and(path(format!("/app/api/integrations/{provider}/ensure")))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": [{ "project_code": code, "outcome": outcome }]
            })))
            .mount(server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/app/api/integrations/contacts/sync"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "results": [{ "project_code": code, "outcome": "synced" }]
        })))
        .mount(server)
        .await;
}

fn command() -> Command {
    Command::from_std(navigator_command())
}

fn navigator_command() -> StdCommand {
    let mut command = StdCommand::new(env!("CARGO_BIN_EXE_navigator"));
    command.env_remove("GITHUB_REPOSITORY");
    command.env_remove("GITHUB_TOKEN");
    command.env_remove("NAVIGATOR_GITHUB_TOKEN");
    command
}

#[test]
fn project_set_exposes_the_live_fill_flags() {
    command()
        .args(["project", "set", "--help"])
        .assert()
        .success()
        .stdout(predicates::str::contains("--from-live"))
        .stdout(predicates::str::contains("--lawyer-dri"))
        .stdout(predicates::str::contains("--client-dri"))
        .stdout(predicates::str::contains("--private-slack-channel"))
        .stdout(predicates::str::contains("--private-notion-page"))
        .stdout(predicates::str::contains("--calendar"))
        .stdout(predicates::str::contains("--booking-url"))
        .stdout(predicates::str::contains("--repository-url <URL>"))
        .stdout(predicates::str::contains("--drive-folder <URL_OR_ID>"));
}

/// `--drive-folder` takes the folder's Drive link, sends the bare id through
/// the same live-row patch as `--calendar`, writes it to the manifest, and
/// reports the deployment's Drive check.
#[tokio::test(flavor = "multi_thread")]
async fn project_set_links_an_existing_drive_folder_by_its_link() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    let checkout = TempDir::new().unwrap();
    fs::write(
        checkout.path().join("navigator.yaml"),
        concat!(
            "version: \"26.9.26\"\nproject:\n  host: www.neonlaw.com\n  name: acme\n",
            "  lawyer_dri: lawyer@example.com\n  client_dri: client@example.com\n",
            "  private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n",
        ),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "id": project_id, "code": "acme" }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/app/api/projects/{project_id}")))
        .and(header("authorization", "Bearer test-token"))
        .and(wiremock::matchers::body_json(serde_json::json!({
            "drive_folder_id": "1SyntheticSharedDriveFolder"
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("navigator-drive-folder-check", "verified")
                .set_body_json(serde_json::json!({})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let output = command()
        .current_dir(checkout.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args([
            "project",
            "set",
            "--drive-folder",
            "https://drive.google.com/drive/u/0/folders/1SyntheticSharedDriveFolder?usp=sharing",
            "--host",
            &host,
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("drive folder 1SyntheticSharedDriveFolder: confirmed with Drive"),
        "{stdout}"
    );
    let manifest = fs::read_to_string(checkout.path().join("navigator.yaml")).unwrap();
    assert!(
        manifest.contains("  drive_folder_id: 1SyntheticSharedDriveFolder\n"),
        "{manifest}"
    );
}

/// A value that is neither a Drive folder link nor an id is refused before
/// anything is written.
#[test]
fn project_set_refuses_a_link_that_is_not_a_drive_folder() {
    let checkout = TempDir::new().unwrap();
    let original = "version: \"26.9.26\"\nproject:\n  host: www.neonlaw.com\n  name: acme\n";
    fs::write(checkout.path().join("navigator.yaml"), original).unwrap();
    command()
        .current_dir(checkout.path())
        .args([
            "project",
            "set",
            "--drive-folder",
            "https://drive.google.com/file/d/1SyntheticFileId/view",
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("drive.google.com folder link"));
    assert_eq!(
        fs::read_to_string(checkout.path().join("navigator.yaml")).unwrap(),
        original
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bulk_setup_runs_every_integration_and_defers_local_work_on_retry() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    mount_setup_doors(
        &server,
        project_id,
        "acme",
        [
            ("slack", "adopted"),
            ("notion", "adopted"),
            ("calendar", "present"),
        ],
    )
    .await;

    for _ in 0..2 {
        let output = command()
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
            .args(["project", "setup", "--all", "--host", &host, "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["results"][0]["project_code"], "acme");
        assert_eq!(
            report["results"][0]["resources"]["workspace"]["outcome"],
            "deferred"
        );
        assert!(
            report["results"][0]["resources"]["publisher"].is_null(),
            "Portal publisher provisioning is retired"
        );
        assert_eq!(
            report["results"][0]["resources"]["drive"]["outcome"],
            "created"
        );
        assert_eq!(
            report["results"][0]["resources"]["forgejo"]["outcome"],
            "present"
        );
        assert_eq!(
            report["results"][0]["resources"]["slack"]["outcome"],
            "adopted"
        );
        assert_eq!(
            report["results"][0]["resources"]["notion"]["outcome"],
            "adopted"
        );
        assert_eq!(
            report["results"][0]["resources"]["calendar"]["outcome"],
            "present"
        );
        assert_eq!(
            report["results"][0]["resources"]["contacts"]["outcome"],
            "synced"
        );
    }
}

/// A closed Project's calendar is made read-only rather than re-shared, and
/// setup still counts that as converged.
#[tokio::test(flavor = "multi_thread")]
async fn setup_reports_a_read_only_calendar_as_converged() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    mount_setup_doors(
        &server,
        project_id,
        "acme",
        [
            ("slack", "adopted"),
            ("notion", "adopted"),
            ("calendar", "read_only"),
        ],
    )
    .await;

    mount_workspace_inventory(
        &server,
        project_id,
        "closed",
        Some("https://forge.example/acme"),
    )
    .await;

    let output = command()
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args(["project", "setup", "acme", "--host", &host, "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["results"][0]["resources"]["calendar"]["outcome"],
        "read_only"
    );
    assert_eq!(
        report["results"][0]["resources"]["workspace"]["outcome"],
        "read_only"
    );
}

async fn mount_workspace_inventory(
    server: &MockServer,
    project_id: Uuid,
    status: &str,
    origin: Option<&str>,
) {
    Mock::given(method("GET"))
        .and(path(format!("/app/api/projects/{project_id}")))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "code": "acme",
            "status": status,
            "firm_id": null,
            "brand": "sample",
            "repository_remotes": {
                "origin": origin,
                "forgejo": null,
                "forgejo_status": "not_configured"
            }
        })))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn single_project_setup_reports_an_unlinked_source_and_keeps_the_integration_results() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    mount_setup_doors(
        &server,
        project_id,
        "acme",
        [
            ("slack", "adopted"),
            ("notion", "adopted"),
            ("calendar", "present"),
        ],
    )
    .await;
    mount_workspace_inventory(&server, project_id, "pitch", None).await;

    let output = command()
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args(["project", "setup", "acme", "--host", &host, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let resources = &report["results"][0]["resources"];
    assert_eq!(resources["calendar"]["outcome"], "present");
    assert_eq!(resources["workspace"]["outcome"], "incomplete");
    assert_eq!(
        resources["workspace"]["detail"],
        "source repository is not linked"
    );
}

fn git_fixture(dir: &std::path::Path, args: &[&str]) -> String {
    let output = StdCommand::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // Exercise creation and retry through one end-to-end fixture.
async fn forgejo_first_create_reports_completed_steps_and_setup_retries_the_same_project() {
    use model::forgejo_governance::{Policy, REQUIRED_CHECK_CONTEXT};
    use serde_json::json;

    if StdCommand::new("jj").arg("--version").output().is_err() {
        return;
    }
    for fail_provisioning in [false, true] {
        let site = MockServer::start().await;
        let forge = MockServer::start().await;
        let host = site.uri();
        let forge_host = forge.uri();
        let origin = "ssh://git@127.0.0.1/firm/acme.git";
        let id = Uuid::now_v7();
        let entity = Uuid::now_v7();
        let temp = TempDir::new().unwrap();
        let credentials = credentials(&temp, &host);
        let dir = temp.path().canonicalize().unwrap();
        let seed = dir.join("seed");
        fs::create_dir(&seed).unwrap();
        git_fixture(&seed, &["init", "--initial-branch=main"]);
        fs::write(seed.join("navigator.yaml"), format!(
            "version: 26.12.10\nproject:\n  host: {host}\n  name: acme\n  lawyer_dri: lawyer@example.test\n  client_dri: client@example.test\n  private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n"
        )).unwrap();
        git_fixture(&seed, &["add", "navigator.yaml"]);
        git_fixture(
            &seed,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "--no-gpg-sign",
                "-m",
                "Published source",
            ],
        );
        let main = git_fixture(&seed, &["rev-parse", "HEAD"]);
        let bare = dir.join("origin.git");
        git_fixture(&dir, &["clone", "--bare", "seed", "origin.git"]);

        mount_setup_doors(
            &site,
            id,
            "acme",
            [
                ("slack", "present"),
                ("calendar", "present"),
                ("notion", "present"),
            ],
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .with_priority(1)
            .up_to_n_times(1)
            .mount(&site)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id":id, "code":"acme", "status":"open", "repository_url":origin}
            ])))
            .with_priority(2)
            .mount(&site)
            .await;
        Mock::given(method("POST")).and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": id, "code":"acme", "name":"Example Project", "status":"open", "entity_id":entity
            }))).expect(1).mount(&site).await;
        Mock::given(method("GET")).and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id":Uuid::now_v7(), "email":"client@example.test", "name":"Example Client", "role":"client"}
            ]))).mount(&site).await;
        Mock::given(method("GET"))
            .and(path("/app/api/entities"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id":entity, "name":"Example Entity"}
            ])))
            .mount(&site)
            .await;
        let surfaces = format!("/app/api/project-surfaces/{id}");
        Mock::given(method("POST")).and(path(&surfaces))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "code":"acme", "documents_prefix":"projects/acme/documents", "drive_status":"present",
                "repository_status":"present", "repository_url":origin
            })))
            .with_priority(2).mount(&site).await;
        if fail_provisioning {
            Mock::given(method("POST"))
                .and(path(&surfaces))
                .respond_with(
                    ResponseTemplate::new(503).set_body_string("fixture provisioning unavailable"),
                )
                .with_priority(1)
                .up_to_n_times(1)
                .expect(1)
                .mount(&site)
                .await;
        }
        for (door, body) in [
            (
                format!("/app/api/projects/{id}"),
                json!({
                    "code":"acme", "status":"open", "brand":"sample",
                    "repository_remotes":{"origin":origin, "forgejo":origin, "forgejo_status":"verified"}
                }),
            ),
            (
                surfaces,
                json!({
                    "code":"acme", "repository_url":origin, "lawyer_dri":["lawyer@example.test"],
                    "client_dri":["client@example.test"], "private_slack_channel":null, "private_notion_page":null
                }),
            ),
            ("/app/api/firm-libraries".into(), json!([])),
        ] {
            Mock::given(method("GET"))
                .and(path(door))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&site)
                .await;
        }

        let policy = Policy::new(REQUIRED_CHECK_CONTEXT).unwrap();
        let mut repository = Policy::repository();
        repository["private"] = true.into();
        repository["has_actions"] = true.into();
        for (door, body) in [
            ("", repository),
            ("/branch_protections", json!([policy.branch()])),
            ("/branch_protections/main", policy.branch()),
            (
                "/actions/runs",
                json!({"workflow_runs":[{
                    "id":1, "index_in_repo":1, "commit_sha":main, "workflow_id":"cd.yml", "event":"push",
                    "html_url":format!("{forge_host}/firm/acme/actions/runs/1"), "status":"success"
                }]}),
            ),
            ("/actions/tasks", json!({"workflow_runs":[]})),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/api/v1/repos/firm/acme{door}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&forge)
                .await;
        }
        if !fail_provisioning {
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/firm/acme/actions/runs"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"workflow_runs":[]})))
                .with_priority(1)
                .up_to_n_times(1)
                .expect(1)
                .mount(&forge)
                .await;
        }
        let rewrite = format!("url.{}.insteadOf", bare.display());
        let helper = format!("credential.{forge_host}.helper");
        let fixture_token_expiry = chrono::Utc::now().timestamp() + 600;
        let credential_helper = format!(
            "!f() {{ echo username=fixture; echo password=fixture-token; echo password_expiry_utc={fixture_token_expiry}; }}; f"
        );
        let workspace = dir.join("Navigator");
        let checkout = workspace.join("acme");
        let cli = || {
            let mut cli = command();
            cli.current_dir(&dir)
                .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
                .env("HOME", &dir)
                .env("NAVIGATOR_FORGEJO_ROOT_URL", &forge_host)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_COUNT", "2")
                .env("GIT_CONFIG_KEY_0", &rewrite)
                .env("GIT_CONFIG_VALUE_0", origin)
                .env("GIT_CONFIG_KEY_1", &helper)
                .env("GIT_CONFIG_VALUE_1", &credential_helper);
            cli
        };
        let create = [
            "project",
            "create",
            "--code",
            "acme",
            "--name",
            "Example Project",
            "--client-email",
            "client@example.test",
            "--entity-name",
            "Example Entity",
            "--attest",
            "--host",
            &host,
        ];
        let created = cli()
            .args(create)
            .assert()
            .success()
            .stdout(predicates::str::contains("status=open"))
            .stdout(predicates::str::contains(
                "run `navigator project setup acme`",
            ));
        if fail_provisioning {
            created
                .stdout(predicates::str::contains("acme repository: request_failed"))
                .stdout(predicates::str::contains("acme workspace: blocked"));
            assert!(!checkout.exists());
        } else {
            created
                .stdout(predicates::str::contains("acme forgejo: present"))
                .stdout(predicates::str::contains("acme source: verified"))
                .stdout(predicates::str::contains(
                    "acme branch_protection: verified",
                ))
                .stdout(predicates::str::contains(format!(
                    "acme workspace: verified ({})",
                    checkout.display()
                )))
                .stdout(predicates::str::contains(
                    "acme workspace_checks: incomplete",
                ));
            assert!(checkout.join(".jj").is_dir());
        }

        let site_count = site.received_requests().await.unwrap().len();
        let forge_count = forge.received_requests().await.unwrap().len();
        cli()
            .args(create)
            .assert()
            .failure()
            .stderr(predicates::str::contains("already exists"));
        let requests = site.received_requests().await.unwrap();
        assert_eq!(requests.len(), site_count + 1);
        assert_eq!(requests[site_count].url.path(), "/app/api/projects");
        assert_eq!(requests[site_count].method, wiremock::http::Method::GET);
        assert_eq!(forge.received_requests().await.unwrap().len(), forge_count);

        for _ in 0..2 {
            let output = cli()
                .args(["project", "setup", "acme", "--host", &host, "--json"])
                .assert()
                .success();
            let report: Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
            let resources = &report["results"][0]["resources"];
            assert_eq!(resources["forgejo"]["outcome"], "present");
            assert_eq!(resources["source"]["outcome"], "verified");
            assert_eq!(resources["branch_protection"]["outcome"], "verified");
            assert_eq!(resources["workspace"]["outcome"], "verified");
            assert_eq!(resources["workspace"]["detail"], checkout.to_str().unwrap());
            assert!(resources.get("forgejo_mirror").is_none());
            assert!(checkout.join(".jj").is_dir());
            assert_eq!(git_fixture(&checkout, &["rev-parse", "origin/main"]), main);
        }
    }
}

/// `--calendar` writes the manifest and the live row; `--booking-url` writes
/// the live row only.
#[tokio::test(flavor = "multi_thread")]
async fn project_set_records_the_calendar_and_booking_link() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    let checkout = TempDir::new().unwrap();
    fs::write(
        checkout.path().join("navigator.yaml"),
        concat!(
            "version: \"26.9.26\"\nproject:\n  host: www.neonlaw.com\n  name: acme\n",
            "  lawyer_dri: lawyer@example.com\n  client_dri: client@example.com\n",
            "  private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n",
        ),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "id": project_id, "code": "acme" }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/app/api/projects/{project_id}")))
        .and(header("authorization", "Bearer test-token"))
        .and(wiremock::matchers::body_json(serde_json::json!({
            "calendar_id": "c_0123@group.calendar.example.com",
            "booking_url": "https://calendar.app.google/synthetic"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;

    let output = command()
        .current_dir(checkout.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args([
            "project",
            "set",
            "--calendar",
            "c_0123@group.calendar.example.com",
            "--booking-url",
            "https://calendar.app.google/synthetic",
            "--host",
            &host,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest = fs::read_to_string(checkout.path().join("navigator.yaml")).unwrap();
    assert!(
        manifest.contains("  calendar_id: c_0123@group.calendar.example.com\n"),
        "{manifest}"
    );
    assert!(
        !manifest.contains("booking"),
        "the booking link lives on the live Project only: {manifest}"
    );
}

/// A malformed value is refused before anything is written.
#[test]
fn project_set_refuses_a_malformed_calendar_without_writing() {
    let checkout = TempDir::new().unwrap();
    let original = "version: \"26.9.26\"\nproject:\n  host: www.neonlaw.com\n  name: acme\n";
    fs::write(checkout.path().join("navigator.yaml"), original).unwrap();
    command()
        .current_dir(checkout.path())
        .args(["project", "set", "--calendar", "not a calendar"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("calendar id"));
    assert_eq!(
        fs::read_to_string(checkout.path().join("navigator.yaml")).unwrap(),
        original
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn project_set_from_live_uses_the_stored_bearer_and_fills_required_coordinates() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    let checkout = TempDir::new().unwrap();
    fs::write(
        checkout.path().join("navigator.yaml"),
        "version: \"26.9.26\"\nproject:\n    host: www.neonlaw.com\n    name: acme\n",
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "id": project_id, "code": "acme", "firm_id":"00000000-0000-0000-0000-000000000001", "brand":"sample" }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/app/api/project-surfaces/{project_id}")))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "code": "acme",
            "legal_plan": "Sample Panel",
            "repository_url": "https://github.com/org/acme",
            "lawyer_dri": ["lawyer@example.com"],
            "client_dri": ["client@example.com"],
            "private_slack_channel": "https://slack.com/archives/private",
            "private_notion_page": "https://notion.so/private"
        })))
        .mount(&server)
        .await;

    let output = command()
        .current_dir(checkout.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args(["project", "set", "--from-live", "--host", &host])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest = fs::read_to_string(checkout.path().join("navigator.yaml")).unwrap();
    for value in [
        "firm: 00000000-0000-0000-0000-000000000001",
        "brand: sample",
        "legal_plan: Sample Panel",
        "lawyer@example.com",
        "client@example.com",
        "https://slack.com/archives/private",
        "https://notion.so/private",
    ] {
        assert!(manifest.contains(value), "missing {value}: {manifest}");
    }
    assert!(manifest.contains("\n    firm: "), "{manifest}");
    assert!(manifest.contains("\n    brand: sample\n"), "{manifest}");
    // A coordinate edit with current ownership must not claim an ownership edit,
    // in either the actual change report or its dry-run preview.
    for dry_run in [false, true] {
        fs::write(
            checkout.path().join("navigator.yaml"),
            manifest.replace("lawyer@example.com", "previous-lawyer@example.com"),
        )
        .unwrap();
        let mut cmd = command();
        cmd.current_dir(checkout.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
            .args(["project", "set", "--from-live", "--host", &host]);
        if dry_run {
            cmd.arg("--dry-run");
        }
        let output = cmd.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(report.contains("lawyer_dri"), "{report}");
        assert!(!report.contains("manifest Firm and brand"), "{report}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn project_set_from_live_adopts_live_ownership_and_a_dry_run_writes_nothing() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials_path = credentials(&login, &host);
    let checkout = TempDir::new().unwrap();
    let project_id = Uuid::now_v7();
    let firm = "00000000-0000-0000-0000-000000000001";
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id":project_id,"code":"acme","firm_id":firm,"brand":"sample"}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/app/api/project-surfaces/{project_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "code":"acme","repository_url":null,
            "lawyer_dri":["lawyer@example.com"],"client_dri":["client@example.com"],
            "private_slack_channel":"https://slack.example.test/private",
            "private_notion_page":"https://notion.example.test/private"
        })))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/app/api/projects/{project_id}")))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    for (declared_firm, brand) in [
        (Some(firm), "other-brand"),
        (Some("00000000-0000-0000-0000-000000000002"), "sample"),
        (None, "sample"),
    ] {
        let firm_line = declared_firm.map_or_else(String::new, |id| format!("  firm: {id}\n"));
        let original = format!("version: 26.9.26\nproject:\n  host: example.test\n  name: acme\n{firm_line}  brand: {brand}\n");
        for dry_run in [true, false] {
            fs::write(checkout.path().join("navigator.yaml"), &original).unwrap();
            let mut cmd = command();
            cmd.current_dir(checkout.path())
                .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
                .args(["project", "set", "--from-live", "--host", &host]);
            if dry_run {
                cmd.arg("--dry-run");
            }
            let output = cmd.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                stdout.contains("manifest brand:") || stdout.contains("manifest firm:"),
                "{stdout}"
            );
            let written = fs::read_to_string(checkout.path().join("navigator.yaml")).unwrap();
            if dry_run {
                assert_eq!(written, original, "a dry run writes nothing");
            } else {
                assert!(written.contains(&format!("firm: {firm}")), "{written}");
                assert!(written.contains("brand: sample"), "{written}");
            }
        }
    }
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method == "GET"));
}

#[tokio::test(flavor = "multi_thread")]
async fn local_gate_refuses_ownership_drift_before_markdown_or_layout_fixes() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials_path = credentials(&login, &host);
    let checkout = TempDir::new().unwrap();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id": Uuid::now_v7(), "code":"acme", "firm_id": Uuid::now_v7(), "brand":"sample"}
        ])))
        .expect(1)
        .mount(&server)
        .await;
    let manifest = format!(
        "version: {}\nproject:\n  host: {host}\n  name: acme\n  firm: {}\n  brand: other\n",
        env!("CARGO_PKG_VERSION"),
        Uuid::now_v7()
    );
    let readme = "# Example\n\nText with trailing whitespace.  \n";
    let workflow = "name: automerge\n# needs canonical layout repair\n";
    fs::create_dir(checkout.path().join(".git")).unwrap();
    fs::create_dir_all(checkout.path().join(".github/workflows")).unwrap();
    for (path, contents) in [
        ("navigator.yaml", manifest.as_str()),
        ("README.md", readme),
        (".github/workflows/automerge.yml", workflow),
    ] {
        fs::write(checkout.path().join(path), contents).unwrap();
    }
    // Select the compiled release so this gate reaches the ownership check.
    let output = command()
        .current_dir(checkout.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .env("NAVIGATOR_RELEASE_TAG", env!("CARGO_PKG_VERSION"))
        .args(["project", "gate"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "ownership drift must be refused");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Firm and brand differ"),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for (path, original) in [
        ("navigator.yaml", manifest.as_str()),
        ("README.md", readme),
        (".github/workflows/automerge.yml", workflow),
    ] {
        assert_eq!(
            fs::read_to_string(checkout.path().join(path)).unwrap(),
            original,
            "{path}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn project_commands_refuse_a_firm_uuid_instead_of_a_name() {
    let server = MockServer::start().await;
    let host = server.uri();
    let login = TempDir::new().unwrap();
    let credentials_path = credentials(&login, &host);
    let checkout = TempDir::new().unwrap();
    let firm = "00000000-0000-0000-0000-000000000001";
    Mock::given(method("GET"))
        .and(path("/app/api/firms"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id":firm,"name":"Example Practice","brands":["sample"]}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    let original = "version: 26.9.26\nproject:\n  host: example.test\n  name: acme\n";
    fs::write(checkout.path().join("navigator.yaml"), original).unwrap();
    for arguments in [
        vec!["project", "set", "--firm", firm, "--brand", "sample"],
        vec![
            "project",
            "create",
            "--name",
            "Sample Matter",
            "--code",
            "acme",
            "--client-email",
            "client@example.com",
            "--entity-name",
            "Sample LLC",
            "--attest",
            "--firm",
            firm,
            "--brand",
            "sample",
        ],
    ] {
        command()
            .current_dir(checkout.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
            .args(arguments)
            .args(["--host", &host])
            .assert()
            .failure()
            .stderr(predicates::str::contains("no Firm with that name"));
    }
    let destination = checkout.path().join("scaffold");
    // Input that ends before the first answer opens nothing.
    terminal::output(
        navigator_command()
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
            .args(["project", "scaffold", "--host", &host, "--dir"])
            .arg(&destination),
        "\u{4}",
    )
    .assert()
    .success()
    .stderr(predicates::str::contains("cancelled before writes"));
    terminal::output(
        navigator_command()
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
            .args([
                "project", "scaffold", "--host", &host, "--firm", firm, "--brand", "sample",
                "--dir",
            ])
            .arg(&destination),
        "Sample Matter\nacme\nSample Client\nclient@example.com\nSample LLC\nyes\n",
    )
    .assert()
    .failure()
    .stderr(predicates::str::contains("no Firm with that name"));
    assert_eq!(
        fs::read_to_string(checkout.path().join("navigator.yaml")).unwrap(),
        original
    );
    assert!(!destination.exists());
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method == "GET"));
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_all_uses_the_visible_project_list() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    mount_setup_doors(
        &server,
        project_id,
        "acme",
        [
            ("slack", "created"),
            ("notion", "created"),
            ("calendar", "created"),
        ],
    )
    .await;

    let output = command()
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args(["project", "setup", "--all", "--host", &host, "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["results"].as_array().unwrap().len(), 1);
    assert_eq!(report["results"][0]["project_code"], "acme");
    assert_eq!(
        report["results"][0]["resources"]["drive"]["outcome"],
        "created"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_reports_partial_failure_and_returns_nonzero() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    mount_setup_doors(
        &server,
        project_id,
        "acme",
        [
            ("slack", "credential_missing"),
            ("notion", "created"),
            ("calendar", "created"),
        ],
    )
    .await;

    let output = command()
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args(["project", "setup", "acme", "--host", &host, "--json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["results"][0]["resources"]["drive"]["outcome"],
        "created"
    );
    assert_eq!(
        report["results"][0]["resources"]["slack"]["outcome"],
        "credential_missing"
    );
    assert_eq!(
        report["results"][0]["resources"]["notion"]["outcome"],
        "created"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_keeps_running_after_an_authorization_refusal() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "id": project_id, "code": "acme" }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/app/api/project-surfaces/{project_id}")))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
            "error": "forbidden",
            "message": "admin tier required"
        })))
        .mount(&server)
        .await;
    for provider in ["slack", "notion", "calendar"] {
        Mock::given(method("POST"))
            .and(path(format!("/app/api/integrations/{provider}/ensure")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": [{ "project_code": "acme", "outcome": "created" }]
            })))
            .mount(&server)
            .await;
    }

    let output = command()
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args(["project", "setup", "acme", "--host", &host, "--json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["results"][0]["resources"]["drive"]["outcome"],
        "request_failed"
    );
    assert_eq!(
        report["results"][0]["resources"]["repository"]["outcome"],
        "request_failed"
    );
    for resource in ["drive", "repository"] {
        let detail = report["results"][0]["resources"][resource]["detail"]
            .as_str()
            .unwrap_or_default();
        assert!(detail.contains("403"), "{resource}: {detail}");
        assert!(
            detail.contains("admin tier required"),
            "{resource}: {detail}"
        );
    }
    assert_eq!(
        report["results"][0]["resources"]["slack"]["outcome"],
        "created"
    );
    assert_eq!(
        report["results"][0]["resources"]["notion"]["outcome"],
        "created"
    );
}

fn slack_checkout() -> TempDir {
    let checkout = TempDir::new().unwrap();
    fs::write(
        checkout.path().join("navigator.yaml"),
        concat!(
            "version: \"26.9.26\"\nproject:\n  host: navigator.example\n  name: acme\n",
            "  lawyer_dri: lawyer@example.com\n  client_dri: client@example.com\n",
            "  private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n",
        ),
    )
    .unwrap();
    checkout
}

async fn slack_project(server: &MockServer, project_id: Uuid) {
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "id": project_id, "code": "acme",
                "internal_slack_channel_id": "C_SYNTHETIC",
                "internal_slack_channel_url": null
            }
        ])))
        .mount(server)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn project_set_slack_repairs_the_live_url_without_replacing_the_channel_id() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    let checkout = slack_checkout();
    let url = "https://slack.example.com/archives/C_SYNTHETIC";
    slack_project(&server, project_id).await;
    Mock::given(method("PATCH"))
        .and(path(format!("/app/api/projects/{project_id}")))
        .and(header("authorization", "Bearer test-token"))
        .and(wiremock::matchers::body_json(serde_json::json!({
            "internal_slack_channel_url": url
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(2)
        .mount(&server)
        .await;
    let mut previous = None;
    for _ in 0..2 {
        let output = command()
            .current_dir(checkout.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
            .args([
                "project",
                "set",
                "--private-slack-channel",
                url,
                "--host",
                &host,
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout)
            .contains("live Project internal_slack_channel_url"));
        let manifest = fs::read_to_string(checkout.path().join("navigator.yaml")).unwrap();
        assert!(manifest.contains(&format!("private_slack_channel: {url}")));
        if let Some(previous) = previous {
            assert_eq!(manifest, previous);
        }
        previous = Some(manifest);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn project_set_slack_dry_run_names_both_writes_and_patch_refusal_preserves_the_manifest() {
    let server = MockServer::start().await;
    let host = server.uri();
    let credentials_dir = TempDir::new().unwrap();
    let credentials_path = credentials(&credentials_dir, &host);
    let project_id = Uuid::now_v7();
    let checkout = slack_checkout();
    let manifest_path = checkout.path().join("navigator.yaml");
    let original = fs::read_to_string(&manifest_path).unwrap();
    let url = "https://slack.example.com/archives/C_SYNTHETIC";
    slack_project(&server, project_id).await;
    Mock::given(method("PATCH"))
        .and(path(format!("/app/api/projects/{project_id}")))
        .respond_with(ResponseTemplate::new(403).set_body_string("Project scope refused"))
        .expect(1)
        .mount(&server)
        .await;
    command()
        .current_dir(checkout.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args([
            "project",
            "set",
            "--private-slack-channel",
            url,
            "--host",
            &host,
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "would update: private_slack_channel, live Project internal_slack_channel_url",
        ));
    assert!(server.received_requests().await.unwrap().is_empty());
    assert_eq!(fs::read_to_string(&manifest_path).unwrap(), original);
    command()
        .current_dir(checkout.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials_path)
        .args([
            "project",
            "set",
            "--private-slack-channel",
            url,
            "--host",
            &host,
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("update live Project failed: 403"))
        .stdout(predicates::str::is_empty());
    assert_eq!(fs::read_to_string(&manifest_path).unwrap(), original);
}

#[test]
fn project_set_slack_refuses_invalid_urls_and_keeps_not_provisioned_local() {
    let checkout = slack_checkout();
    let manifest_path = checkout.path().join("navigator.yaml");
    let original = fs::read_to_string(&manifest_path).unwrap();
    for url in [
        "https://user:secret@slack.example.com/private",
        "https://slack.example.com",
    ] {
        command()
            .current_dir(checkout.path())
            .args(["project", "set", "--private-slack-channel", url])
            .assert()
            .failure()
            .stderr(predicates::str::contains("resource link"));
        assert_eq!(fs::read_to_string(&manifest_path).unwrap(), original);
    }
    command()
        .current_dir(checkout.path())
        .args([
            "project",
            "set",
            "--private-slack-channel",
            "not provisioned",
        ])
        .assert()
        .success()
        .stdout(predicates::str::contains("coordinates already current"));
    assert_eq!(fs::read_to_string(&manifest_path).unwrap(), original);
}
