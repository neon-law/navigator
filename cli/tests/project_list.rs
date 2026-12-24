use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lists_readable_projects_with_checkout_status_and_filters() {
    let server = MockServer::start().await;
    let host = server.uri();
    let workspace = TempDir::new().unwrap();
    for name in ["sample-pitch", "local-only"] {
        let checkout = workspace.path().join("Navigator").join(name);
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(checkout.join("navigator.yaml"), "project: sample\n").unwrap();
    }
    let credentials = workspace.path().join("credentials.json");
    std::fs::write(
        &credentials,
        json!({"hosts": {&host: {"token": "test-token", "expires_at": i64::MAX}}}).to_string(),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("Authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "11111111-1111-4111-8111-111111111111",
             "code": "sample-pitch", "status": "pitch", "description": "Review\n the documents",
             "inserted_at": "2026-11-20T00:55:00Z", "private_notion_page_url": "https://private.invalid"},
            {"code": "sample-closed", "status": "closed", "inserted_at": "2026-10-01T12:00:00Z"}
        ])))
        .expect(2)
        .mount(&server)
        .await;

    let run = |filters: &[&str]| {
        let result = Command::cargo_bin("navigator")
            .unwrap()
            .args(["project", "list", "--host", &host, "--json"])
            .args(filters)
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .env("HOME", workspace.path())
            .assert()
            .success();
        serde_json::from_slice::<Value>(&result.get_output().stdout).unwrap()
    };

    assert_eq!(
        run(&[]),
        json!([
            {"code": "sample-closed", "status": "closed", "opened_on": "2026-10-01",
             "summary": "No summary", "local_checkout": false},
            {"id": "11111111-1111-4111-8111-111111111111",
             "code": "sample-pitch", "status": "pitch", "opened_on": "2026-11-20",
             "summary": "Review the documents", "local_checkout": true}
        ]),
    );
    assert_eq!(
        run(&["--query", "REVIEW", "--status", "pitch"])[0]["code"],
        "sample-pitch",
    );
    server.verify().await;
}
