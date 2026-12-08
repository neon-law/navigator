use assert_cmd::Command;
use serde_json::json;
use std::path::Path;
use uuid::Uuid;
use wiremock::matchers::{bearer_token, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn write_login(file: &Path, host: &str) {
    std::fs::write(
        file,
        json!({"hosts":{host:{"token":"test-session","expires_at":4_102_444_800_i64}}}).to_string(),
    )
    .expect("fake login");
}

fn navigator(credentials: &Path, host: &str) -> Command {
    let mut command = Command::cargo_bin("navigator").expect("Navigator binary");
    command
        .env("NAVIGATOR_CREDENTIALS_FILE", credentials)
        .args(["conflict", "check", "--host", host, "--name", "Pat Client"]);
    command
}

#[tokio::test]
async fn a_clear_conflict_check_names_the_report() {
    let server = MockServer::start().await;
    let host = server.uri();
    let id = Uuid::from_u128(21);
    Mock::given(method("POST"))
        .and(path("/app/api/conflicts/check"))
        .and(bearer_token("test-session"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": id,
            "matches": []
        })))
        .mount(&server)
        .await;
    let fixture = tempfile::tempdir().expect("temporary fixture");
    let credentials = fixture.path().join("credentials.json");
    write_login(&credentials, &host);
    let stdout = String::from_utf8(
        navigator(&credentials, &host)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap();
    assert!(
        stdout.contains(&format!("No matches found. Conflict Check {id}")),
        "{stdout}"
    );
}

#[tokio::test]
async fn a_match_is_printed_for_lawyer_review() {
    let server = MockServer::start().await;
    let host = server.uri();
    let id = Uuid::from_u128(22);
    let record = Uuid::from_u128(23);
    let project = Uuid::from_u128(24);
    Mock::given(method("POST"))
        .and(path("/app/api/conflicts/check"))
        .and(bearer_token("test-session"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": id,
            "matches": [{
                "name": "Pat Client",
                "relationship": "client",
                "source": "person",
                "record_id": record,
                "project_id": project,
                "score": 100,
                "matched_by": "name"
            }]
        })))
        .mount(&server)
        .await;
    let fixture = tempfile::tempdir().expect("temporary fixture");
    let credentials = fixture.path().join("credentials.json");
    write_login(&credentials, &host);
    let stdout = String::from_utf8(
        navigator(&credentials, &host)
            .assert()
            .code(1)
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap();
    assert!(
        stdout.contains(&format!("Matches for lawyer review. Conflict Check {id}")),
        "{stdout}"
    );
    assert!(stdout.contains("Pat Client"), "{stdout}");
    assert!(stdout.contains(&project.to_string()), "{stdout}");
}

#[tokio::test]
async fn a_missing_firm_is_named() {
    let server = MockServer::start().await;
    let host = server.uri();
    Mock::given(method("POST"))
        .and(path("/app/api/conflicts/check"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error":"firm_required"})))
        .mount(&server)
        .await;
    let fixture = tempfile::tempdir().expect("temporary fixture");
    let credentials = fixture.path().join("credentials.json");
    write_login(&credentials, &host);
    let stderr = String::from_utf8(
        navigator(&credentials, &host)
            .assert()
            .code(2)
            .get_output()
            .stderr
            .clone(),
    )
    .unwrap();
    assert!(stderr.contains("select a Firm with --firm"), "{stderr}");
}
