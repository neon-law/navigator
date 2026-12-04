use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use wiremock::matchers::{bearer_token, body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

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
    std::fs::write(
        &credentials,
        json!({"hosts":{&host:{"token":"test-session","expires_at":4102444800_i64}}}).to_string(),
    )
    .expect("fake login");

    let status = json!({
        "post":{"status":"scheduled","publish_at":"2090-01-01T00:00:00Z"},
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
    let source = json!({"brand":"sample","slug":"example-post","providers":["facebook"]});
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
