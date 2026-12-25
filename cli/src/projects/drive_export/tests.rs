use super::*;
use crate::projects::test_login;
use serde_json::json;
use wiremock::matchers::{bearer_token, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MERGE: &str = "0123456789abcdef0123456789abcdef01234567";

fn result(status: &str) -> serde_json::Value {
    json!({ "commit_sha": MERGE, "status": status, "report": { "copied": 2, "unchanged": 1 } })
}

/// The production load balancer answers a POST that states no length with 411.
async fn door(server: &MockServer, times: u64, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/app/api/drive-export"))
        .and(bearer_token("scoped-session"))
        .and(header("content-length", "0"))
        .respond_with(response)
        .up_to_n_times(times)
        .expect(times)
        .mount(server)
        .await;
}

fn checkout(host: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("navigator.yaml"),
        format!("project:\n  name: sample-matter\n  host: {host}\n"),
    )
    .unwrap();
    dir
}

/// Every mint presents a fresh runner token, as Forgejo issues them.
async fn runner(navigator: &MockServer) -> MockServer {
    let issuer = MockServer::start().await;
    for token in ["first-id", "second-id"] {
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": token })))
            .up_to_n_times(1)
            .mount(&issuer)
            .await;
    }
    Mock::given(method("POST"))
        .and(path(crate::remote::DRIVE_EXPORT_MINT_PATH))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({ "token": "scoped-session", "project_code": "sample-matter" }),
            ),
        )
        .mount(navigator)
        .await;
    std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_URL", issuer.uri());
    std::env::set_var("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "synthetic-runner");
    issuer
}

#[test]
fn a_run_waits_through_an_expired_session_and_a_dropped_request() {
    if crate::test_paths::run_in_subprocess(concat!(
        module_path!(),
        "::a_run_waits_through_an_expired_session_and_a_dropped_request"
    )) {
        return;
    }
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let server = MockServer::start().await;
        let _issuer = runner(&server).await;
        door(
            &server,
            1,
            ResponseTemplate::new(200).set_body_json(result("running")),
        )
        .await;
        door(&server, 1, ResponseTemplate::new(503)).await;
        door(&server, 1, ResponseTemplate::new(401)).await;
        door(
            &server,
            1,
            ResponseTemplate::new(200).set_body_json(result("exported")),
        )
        .await;
        let run = wait(&server.uri(), Duration::ZERO, WAIT).await.unwrap();
        assert_eq!(run.status, Status::Exported);
    });
}

#[test]
fn a_run_ends_with_the_servers_verdict() {
    if crate::test_paths::run_in_subprocess(concat!(
        module_path!(),
        "::a_run_ends_with_the_servers_verdict"
    )) {
        return;
    }
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for (status, passes) in [("no_destination", true), ("refused", false)] {
            let server = MockServer::start().await;
            let _issuer = runner(&server).await;
            door(
                &server,
                1,
                ResponseTemplate::new(200).set_body_json(result(status)),
            )
            .await;
            let dir = checkout(&server.uri());
            assert_eq!(run(dir.path()).await.is_ok(), passes, "{status}");
        }
        let server = MockServer::start().await;
        let _issuer = runner(&server).await;
        door(&server, MAX_FAILURES.into(), ResponseTemplate::new(403)).await;
        let error = wait(&server.uri(), Duration::ZERO, WAIT).await.unwrap_err();
        assert!(error.to_string().contains("403"), "{error:#}");

        let server = MockServer::start().await;
        let _issuer = runner(&server).await;
        door(
            &server,
            1,
            ResponseTemplate::new(200).set_body_json(result("running")),
        )
        .await;
        let error = wait(&server.uri(), Duration::ZERO, Duration::ZERO)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("did not finish"), "{error:#}");
    });
}

#[tokio::test]
async fn a_repository_without_a_host_has_nowhere_to_ask() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("navigator.yaml"),
        "project: sample-matter\n",
    )
    .unwrap();
    let error = run(dir.path()).await.unwrap_err();
    assert_eq!(error.to_string(), "navigator.yaml has no host");
}

#[tokio::test]
async fn push_reads_the_merge_commits_own_result() {
    let server = MockServer::start().await;
    let _login = test_login::signed_in(&server.uri()).await;
    let dir = checkout(&server.uri());
    let id = uuid::Uuid::now_v7();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{ "id": id, "code": "sample-matter" }])),
        )
        .mount(&server)
        .await;
    for (response, expected) in [
        (
            ResponseTemplate::new(200).set_body_json(result("exported")),
            "complete: 2 copied, 1 already current, 0 purged",
        ),
        (
            ResponseTemplate::new(404),
            "no export recorded for this merge",
        ),
        (ResponseTemplate::new(500), "result unavailable"),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{id}/drive-export")))
            .and(query_param("commit", MERGE))
            .respond_with(response)
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let shown = for_commit(dir.path(), MERGE).await;
        assert!(shown.starts_with(expected), "{shown}");
    }
}

#[test]
fn each_result_reads_plainly() {
    let run = |value| serde_json::from_value::<Run>(value).unwrap().describe();
    assert!(run(json!({ "status": "no_destination", "report": {} })).starts_with("skipped: "));
    assert_eq!(
        run(json!({ "status": "running", "report": {} })),
        "still running"
    );
    assert_eq!(
        run(json!({ "status": "refused", "report": { "reason": "sharing is open" } })),
        "refused: sharing is open"
    );
    let failed = run(json!({ "status": "failed", "report": {
        "failed": ["a.txt: synthetic"], "removed": ["b.txt"]
    } }));
    assert!(failed.starts_with("failed: 0 copied"), "{failed}");
    assert!(failed.contains("not copied: a.txt: synthetic"), "{failed}");
    assert!(
        failed.contains("no longer in the Project: b.txt"),
        "{failed}"
    );
}
