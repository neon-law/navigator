use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use wiremock::matchers::{bearer_token, body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn brand_credentials(file: &Path, host: &str) {
    std::fs::write(
        file,
        json!({"hosts":{host:{"token":"test-session","expires_at":4_102_444_800_i64}}}).to_string(),
    )
    .expect("fake login");
}

fn run_blog(credentials: &Path, host: &str, args: &[&str]) -> Value {
    let output = Command::cargo_bin("navigator")
        .expect("Navigator binary")
        .env("NAVIGATOR_CREDENTIALS_FILE", credentials)
        .args(["site", "blog", "--host", host])
        .args(args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&output).expect("valid JSON")
}

#[tokio::test]
async fn navigator_preflights_queues_and_reads_a_brand_post() {
    let server = MockServer::start().await;
    let host = server.uri();
    let fixture = tempfile::tempdir().expect("temporary fixture");
    let credentials = fixture.path().join("credentials.json");
    brand_credentials(&credentials, &host);

    let status = json!({
        "post":{
            "status":"scheduled",
            "publish_at":"2090-01-01T00:00:00Z",
            "body_markdown":"First paragraph.\n\nSecond paragraph with a tab: \tExample.",
        },
        "publisher_configured":true,
        "connection_setup":{"facebook":true},
        "accounts":[{
            "brand_key":"sample","provider":"facebook","provider_account_id":"test-account",
            "display_name":"Sample Brand","status":"connected",
            "scopes":["pages_show_list","pages_read_engagement","pages_manage_posts","pages_manage_engagement"],
        }],
        "publications":[]
    });
    Mock::given(method("GET"))
        .and(path("/app/api/blog/sample/example-post"))
        .and(bearer_token("test-session"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&status))
        .expect(2)
        .mount(&server)
        .await;
    let source = json!({
        "brand":"sample","slug":"example-post","providers":["facebook"],
        "tiktok_caption": "Approved synthetic copy 🌿. ".repeat(10),
        "linkedin_caption": "Different approved synthetic copy.".repeat(8),
        "x_caption": "A separate approved caption.",
    });
    let post_file = fixture.path().join("post.yaml");
    std::fs::write(&post_file, serde_yaml::to_string(&source).unwrap()).expect("Post source");
    Mock::given(method("POST"))
        .and(path("/app/api/blog"))
        .and(bearer_token("test-session"))
        .and(body_json(source))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"outcome":"queued"})))
        .expect(1)
        .mount(&server)
        .await;

    let ready = run_blog(
        &credentials,
        &host,
        &[
            "preflight",
            "sample",
            "example-post",
            "--providers",
            "facebook",
        ],
    );
    assert_eq!(ready["account_ids"]["facebook"], "test-account");
    let queued = run_blog(
        &credentials,
        &host,
        &["publish", post_file.to_str().unwrap()],
    );
    assert_eq!(queued["outcome"], "queued");
    assert_eq!(
        run_blog(&credentials, &host, &["status", "sample", "example-post"]),
        status
    );
}

#[tokio::test]
async fn a_failed_blog_status_names_the_read_route_and_leaves_stdout_empty() {
    let server = MockServer::start().await;
    let host = server.uri();
    let fixture = tempfile::tempdir().unwrap();
    let credentials = fixture.path().join("credentials.json");
    brand_credentials(&credentials, &host);
    Mock::given(method("GET"))
        .and(path("/app/api/blog/sample/example-post"))
        .respond_with(ResponseTemplate::new(502))
        .expect(1)
        .mount(&server)
        .await;

    let output = Command::cargo_bin("navigator")
        .unwrap()
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
        .args([
            "site",
            "blog",
            "status",
            "sample",
            "example-post",
            "--host",
            &host,
        ])
        .output()
        .expect("run status");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.starts_with("navigator: blog:"), "{error}");
    assert!(
        error.contains("GET /app/api/blog/sample/example-post"),
        "{error}"
    );
    assert!(error.contains("502") && error.contains("retry"), "{error}");
}
