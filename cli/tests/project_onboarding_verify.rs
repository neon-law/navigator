//! The Project onboarding verify command attests a manual execution (LAW-654).
use assert_cmd::Command;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn credentials(host: &str) -> String {
    serde_json::json!({"hosts": {host.to_string(): {
        "token": "test-token", "person_email": "lawyer@example.com",
        "role": "lawyer", "expires_at": i64::MAX
    }}})
    .to_string()
}

async fn mount_project(server: &MockServer, id: uuid::Uuid, asset_id: uuid::Uuid) {
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id": id, "code": "acme"}
        ])))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/app/api/projects/{id}/status")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "onboarding": {"filed": true, "documents": [
                {"id": asset_id, "visibility": "internal"}
            ]}
        })))
        .mount(server)
        .await;
}

#[tokio::test]
async fn verify_posts_the_attestation_and_prints_the_reply() {
    let server = MockServer::start().await;
    let root = tempfile::TempDir::new().unwrap();
    let host = server.uri();
    std::fs::write(
        root.path().join("navigator.yaml"),
        format!("version: 26.10.1\nproject:\n  host: {host}\n  name: acme\n"),
    )
    .unwrap();
    std::fs::write(root.path().join("credentials.json"), credentials(&host)).unwrap();
    let id = uuid::Uuid::now_v7();
    let asset_id = uuid::Uuid::now_v7();
    mount_project(&server, id, asset_id).await;
    Mock::given(method("POST"))
        .and(path(format!("/app/api/projects/{id}/onboarding/verify")))
        .and(body_partial_json(serde_json::json!({
            "asset_id": asset_id,
            "method": "wet_ink",
            "client_signed_on": "2026-03-14",
            "firm_signed_on": "2026-03-15",
            "apply": true
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "applied": true, "method": "wet_ink",
            "client_signed_on": "2026-03-14", "firm_signed_on": "2026-03-15"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root.path())
        .env(
            "NAVIGATOR_CREDENTIALS_FILE",
            root.path().join("credentials.json"),
        )
        .args([
            "project",
            "onboarding",
            "verify",
            "--method",
            "wet_ink",
            "--client-signed-on",
            "2026-03-14",
            "--firm-signed-on",
            "2026-03-15",
            "--apply",
        ])
        .assert()
        .success()
        .stdout(
            "Onboarding verified: wet_ink · client 2026-03-14, Firm countersigned on 2026-03-15.\n",
        );
    server.verify().await;
}

#[tokio::test]
async fn verify_without_apply_is_a_dry_run() {
    let server = MockServer::start().await;
    let root = tempfile::TempDir::new().unwrap();
    let host = server.uri();
    std::fs::write(
        root.path().join("navigator.yaml"),
        format!("version: 26.10.1\nproject:\n  host: {host}\n  name: acme\n"),
    )
    .unwrap();
    std::fs::write(root.path().join("credentials.json"), credentials(&host)).unwrap();
    let id = uuid::Uuid::now_v7();
    let asset_id = uuid::Uuid::now_v7();
    mount_project(&server, id, asset_id).await;
    Mock::given(method("POST"))
        .and(path(format!("/app/api/projects/{id}/onboarding/verify")))
        .and(body_partial_json(serde_json::json!({"apply": false})))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "applied": false, "method": "wet_ink",
            "client_signed_on": "2026-03-14", "firm_signed_on": "2026-03-14"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", root.path().join("credentials.json"))
        .args([
            "project", "onboarding", "verify", "--method", "wet_ink",
            "--client-signed-on", "2026-03-14",
        ])
        .assert()
        .success()
        .stdout(
            "Onboarding verified: wet_ink · client 2026-03-14, Firm countersigned on 2026-03-14 (dry run; pass --apply to record it).\n",
        );
    server.verify().await;
}

#[tokio::test]
async fn a_refused_verification_fails_with_the_door_message() {
    let server = MockServer::start().await;
    let root = tempfile::TempDir::new().unwrap();
    let host = server.uri();
    std::fs::write(
        root.path().join("navigator.yaml"),
        format!("version: 26.10.1\nproject:\n  host: {host}\n  name: acme\n"),
    )
    .unwrap();
    std::fs::write(root.path().join("credentials.json"), credentials(&host)).unwrap();
    let id = uuid::Uuid::now_v7();
    let asset_id = uuid::Uuid::now_v7();
    mount_project(&server, id, asset_id).await;
    Mock::given(method("POST"))
        .and(path(format!("/app/api/projects/{id}/onboarding/verify")))
        .respond_with(ResponseTemplate::new(422).set_body_json(serde_json::json!({
            "error": "envelope_adoption",
            "message": "The DocuSign envelope has not been completed."
        })))
        .expect(1)
        .mount(&server)
        .await;
    Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root.path())
        .env(
            "NAVIGATOR_CREDENTIALS_FILE",
            root.path().join("credentials.json"),
        )
        .args([
            "project",
            "onboarding",
            "verify",
            "--method",
            "docusign_countersign",
            "--client-signed-on",
            "2026-03-14",
            "--envelope-id",
            "0196f39a-1c23-7d10-bc5e-3f2a9d4c1b77",
            "--apply",
        ])
        .assert()
        .failure()
        .stderr("acme 422 Unprocessable Entity: The DocuSign envelope has not been completed.\n");
    server.verify().await;
}
