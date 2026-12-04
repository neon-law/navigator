//! Public asset commands use private site credentials and verify public readback.
use assert_cmd::Command;
use base64::Engine as _;
use cli::credentials::{self, Credentials, HostCredential};
use std::path::Path;
use wiremock::matchers::{bearer_token, body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn credentials(hosts: &[&str]) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut credentials = Credentials::default();
    for host in hosts {
        credentials.set(
            *host,
            HostCredential {
                token: "test-session".into(),
                person_email: None,
                role: Some("admin".into()),
                expires_at: i64::MAX,
            },
        );
    }
    credentials::save(file.path(), &credentials).unwrap();
    file
}

fn run_upload(
    credentials: &Path,
    root: &Path,
    hosts: &[String],
    asset: &Path,
    key: Option<&str>,
) -> Option<i32> {
    let mut command = Command::cargo_bin("navigator").unwrap();
    command
        .current_dir(root)
        .env("NAVIGATOR_CREDENTIALS_FILE", credentials)
        .args(["site", "asset", "upload"]);
    for host in hosts {
        command.args(["--host", host]);
    }
    if let Some(key) = key {
        command.args(["--key", key]);
    }
    let output = command.arg(asset).output().unwrap();
    output.status.code()
}

fn write_asset(dir: &std::path::Path, relative: &str, bytes: &[u8]) -> std::path::PathBuf {
    let full = dir.join("server/public").join(relative);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(&full, bytes).unwrap();
    std::path::PathBuf::from(relative)
}

#[tokio::test(flavor = "current_thread")]
async fn upload_refuses_without_a_stored_login() {
    let server = MockServer::start().await;
    let credentials = credentials(&[]);
    let workdir = tempfile::tempdir().unwrap();
    let asset = write_asset(workdir.path(), "brand/rabbit.svg", b"<svg></svg>");

    let exit_code = run_upload(
        credentials.path(),
        workdir.path(),
        &[server.uri()],
        &asset,
        None,
    );

    assert_eq!(exit_code, Some(1));
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "an unauthenticated caller must never reach the network"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn upload_sends_the_bearer_the_digest_and_verifies_the_public_read_back() {
    let server = MockServer::start().await;
    let server_uri = server.uri();
    let credentials = credentials(&[server_uri.as_str()]);
    let workdir = tempfile::tempdir().unwrap();
    let bytes = b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".to_vec();
    let asset = write_asset(workdir.path(), "brand/rabbit.svg", &bytes);
    let sha256 = model::documents::sha256_hex(&bytes);

    Mock::given(method("POST"))
        .and(path("/app/api/assets"))
        .and(bearer_token("test-session"))
        .and(body_json(serde_json::json!({
            "key": "brand/rabbit.svg",
            "content_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
            "content_type": "image/svg+xml",
            "sha256": sha256,
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "key": "brand/rabbit.svg",
            "bytes": bytes.len(),
            "content_type": "image/svg+xml",
            "sha256": sha256,
            "unchanged": false,
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/assets/brand/rabbit.svg"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(bytes.clone())
                .insert_header("content-type", "image/svg+xml"),
        )
        .expect(1)
        .mount(&server)
        .await;

    let exit_code = run_upload(
        credentials.path(),
        workdir.path(),
        &[server_uri],
        &asset,
        None,
    );

    assert_eq!(exit_code, Some(0));
}

#[tokio::test(flavor = "current_thread")]
async fn upload_reports_each_host_and_fails_non_zero_when_one_host_errors() {
    let good = MockServer::start().await;
    let bad = MockServer::start().await;
    let good_uri = good.uri();
    let bad_uri = bad.uri();
    let credentials = credentials(&[good_uri.as_str(), bad_uri.as_str()]);
    let workdir = tempfile::tempdir().unwrap();
    let bytes = b"\x89PNG logo bytes".to_vec();
    let asset = write_asset(workdir.path(), "brand/logo.png", &bytes);
    let sha256 = model::documents::sha256_hex(&bytes);

    Mock::given(method("POST"))
        .and(path("/app/api/assets"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "key": "brand/logo.png",
            "bytes": bytes.len(),
            "content_type": "image/png",
            "sha256": sha256,
            "unchanged": false,
        })))
        .mount(&good)
        .await;
    Mock::given(method("GET"))
        .and(path("/assets/brand/logo.png"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(bytes.clone())
                .insert_header("content-type", "image/png"),
        )
        .mount(&good)
        .await;
    Mock::given(method("POST"))
        .and(path("/app/api/assets"))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
            "error": "forbidden",
            "message": "not an admin",
        })))
        .mount(&bad)
        .await;

    let exit_code = run_upload(
        credentials.path(),
        workdir.path(),
        &[good_uri, bad_uri],
        &asset,
        None,
    );

    assert_eq!(exit_code, Some(1));
}

#[tokio::test(flavor = "current_thread")]
async fn upload_refuses_an_unsupported_extension() {
    let server = MockServer::start().await;
    let server_uri = server.uri();
    let credentials = credentials(&[server_uri.as_str()]);
    let workdir = tempfile::tempdir().unwrap();
    let asset = write_asset(workdir.path(), "brand/mystery.bin", b"bytes");

    let exit_code = run_upload(
        credentials.path(),
        workdir.path(),
        &[server_uri],
        &asset,
        None,
    );

    assert_eq!(exit_code, Some(2));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn upload_requires_an_explicit_key_outside_server_public() {
    let server = MockServer::start().await;
    let server_uri = server.uri();
    let credentials = credentials(&[server_uri.as_str()]);
    let workdir = tempfile::tempdir().unwrap();
    let outside = workdir.path().join("generated").join("art.png");
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    std::fs::write(&outside, b"art bytes").unwrap();

    let exit_code = run_upload(
        credentials.path(),
        workdir.path(),
        &[server_uri],
        &outside,
        None,
    );

    assert_eq!(exit_code, Some(2));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn upload_accepts_an_explicit_key_for_an_asset_outside_server_public() {
    let server = MockServer::start().await;
    let server_uri = server.uri();
    let credentials = credentials(&[server_uri.as_str()]);
    let workdir = tempfile::tempdir().unwrap();
    let outside = workdir.path().join("generated").join("art.png");
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    let bytes = b"\x89PNG art bytes".to_vec();
    std::fs::write(&outside, &bytes).unwrap();
    let sha256 = model::documents::sha256_hex(&bytes);

    Mock::given(method("POST"))
        .and(path("/app/api/assets"))
        .and(body_json(serde_json::json!({
            "key": "img/daybridge/video-art.png",
            "content_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
            "content_type": "image/png",
            "sha256": sha256,
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "key": "img/daybridge/video-art.png",
            "bytes": bytes.len(),
            "content_type": "image/png",
            "sha256": sha256,
            "unchanged": false,
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/assets/img/daybridge/video-art.png"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(bytes.clone())
                .insert_header("content-type", "image/png"),
        )
        .expect(1)
        .mount(&server)
        .await;

    let exit_code = run_upload(
        credentials.path(),
        workdir.path(),
        &[server_uri],
        &outside,
        Some("img/daybridge/video-art.png"),
    );

    assert_eq!(exit_code, Some(0));
}
