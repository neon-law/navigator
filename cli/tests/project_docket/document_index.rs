//! `navigator project index` and `navigator project search --semantic` against
//! a synthetic site.
use assert_cmd::Command;
use serde_json::json;
use uuid::Uuid;
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn the_index_is_read_refreshed_and_searched_through_the_site() {
    let server = MockServer::start().await;
    let root = tempfile::TempDir::new().unwrap();
    let host = server.uri();
    let id = Uuid::now_v7();
    let credentials = root.path().join("credentials.json");
    std::fs::write(
        &credentials,
        json!({"hosts":{host.clone():{
            "token":"test-token", "person_email":"lawyer@example.com", "role":"lawyer",
            "expires_at":i64::MAX
        }}})
        .to_string(),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(root.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args(["project"])
            .args(args)
            .args(["--project", "acme", "--host", &host])
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let index = format!("/app/api/projects/{id}/document-index");
    let row = json!({
        "slug": "lease.pdf", "version": 1, "kind": "correspondence", "visibility": "internal",
        "document_date": "2026-03-04", "summary": "A synthetic lease.", "stale": false,
        "key_fields": {"amounts": ["$1,250.00"]}
    });
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id": id, "code": "acme"}])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(&index))
        .and(query_param("kind", "correspondence"))
        .and(query_param("since", "2026-01-01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"documents": [row]})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{index}/refresh")))
        .and(body_json(json!({"all": false, "dry_run": true})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"documents": [row]})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{index}/search")))
        .and(body_json(
            json!({"question": "When may they park?", "words": "garage", "limit": 5}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"hits": [
            {"slug": "lease.pdf", "version": 1, "page": 2, "excerpt": "The tenant may park."}
        ]})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{index}/search")))
        .respond_with(ResponseTemplate::new(409).set_body_json(
            json!({"error": "semantic_search_off", "reason": "choose an embedding model"}),
        ))
        .with_priority(9)
        .mount(&server)
        .await;

    let filters = ["--kind", "correspondence", "--since", "2026-01-01"];
    let (ok, listed, _) = run(&[&["index", "--json", "--query", "1,250"][..], &filters].concat());
    assert!(ok);
    assert_eq!(
        listed.trim(),
        json!({"documents": [{"slug": "lease.pdf", "version": 1, "kind": "correspondence",
            "date": "2026-03-04", "summary": "A synthetic lease."}]})
        .to_string()
    );
    // The words are matched here and never sent in a URL. The port and the
    // Project id may hold any digits.
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| !request.url.query().unwrap_or_default().contains("250")));
    let (ok, preview, _) = run(&["index", "refresh", "--dry-run"]);
    assert!(ok && preview.contains("would read 1 document(s):\n  lease.pdf"));
    let (ok, found, _) = run(&["search", "garage", "--semantic", "When may they park?"]);
    assert!(ok);
    assert_eq!(found, "lease.pdf v1 page 2\n    The tenant may park.\n");
    let (ok, _, error) = run(&["search", "--semantic", "Anything else?"]);
    assert!(!ok && error.contains("choose an embedding model"));
}
