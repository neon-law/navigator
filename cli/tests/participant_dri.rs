//! DRI changes use the existing audited participation command doors.
use assert_cmd::Command;
use tempfile::TempDir;
use uuid::Uuid;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn participant_dri_designates_and_clears_through_the_authenticated_door() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let id = Uuid::now_v7();
    let row = Uuid::now_v7();
    let credentials = root.path().join("credentials.json");
    std::fs::write(
        &credentials,
        serde_json::json!({"hosts":{host.clone():{
            "token":"test-token", "person_email":"lawyer@example.com", "role":"lawyer",
            "expires_at":i64::MAX
        }}})
        .to_string(),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id":id,"code":"acme"}
        ])))
        .expect(5)
        .mount(&server)
        .await;
    let person = Uuid::now_v7();
    let rows = serde_json::json!([{"id":row,"person_id":person,
        "participation":"client","is_client_dri":false,"is_lawyer_dri":false},{"id":Uuid::now_v7(),"person_id":Uuid::now_v7(),"participation":"lawyer"}]);
    Mock::given(method("GET"))
        .and(path(format!("/app/api/projects/{id}/participants")))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&rows))
        .expect(3)
        .mount(&server)
        .await;
    for (filter, expected) in [
        (None, rows.clone()),
        (Some(person), serde_json::json!([rows[0]])),
        (Some(Uuid::now_v7()), serde_json::json!([])),
    ] {
        let mut cmd = Command::cargo_bin("navigator").unwrap();
        cmd.current_dir(root.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args([
                "project",
                "participant",
                "list",
                "--project",
                "acme",
                "--host",
                &host,
            ]);
        if let Some(id) = filter {
            cmd.arg("--person-id").arg(id.to_string());
        }
        let result = cmd.assert().success();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&result.get_output().stdout).unwrap(),
            expected
        );
    }
    for verb in ["PUT", "DELETE"] {
        let mut request = Mock::given(method(verb))
            .and(path(format!(
                "/app/api/projects/{id}/participants/{row}/dri"
            )))
            .and(header("authorization", "Bearer test-token"));
        if verb == "PUT" {
            request = request.and(header("content-length", "0"));
        }
        request
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
    }
    for clear in [false, true] {
        let mut cmd = Command::cargo_bin("navigator").unwrap();
        cmd.current_dir(root.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args([
                "project",
                "participant",
                "dri",
                &row.to_string(),
                "--project",
                "acme",
                "--host",
                &host,
            ]);
        if clear {
            cmd.arg("--clear");
        }
        cmd.assert().success();
    }
    server.verify().await;
}

#[tokio::test]
async fn participant_remove_targets_one_row_and_names_the_required_successor() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let project = Uuid::now_v7();
    let row = Uuid::now_v7();
    let credentials = root.path().join("credentials.json");
    std::fs::write(
        &credentials,
        serde_json::json!({"hosts":{host.clone():{
            "token":"test-token", "person_email":"lawyer@example.com", "role":"lawyer",
            "expires_at":i64::MAX
        }}})
        .to_string(),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id":project,"code":"acme"}
        ])))
        .expect(3)
        .mount(&server)
        .await;
    for (status, body, expected) in [
        (204, serde_json::Value::Null, "Project participant removed"),
        (
            409,
            serde_json::json!({"error":"dri_lockout"}),
            "designate another lawyer DRI",
        ),
        (404, serde_json::Value::Null, "404"),
    ] {
        let response = if body.is_null() {
            ResponseTemplate::new(status)
        } else {
            ResponseTemplate::new(status).set_body_json(body)
        };
        let _mock = Mock::given(method("DELETE"))
            .and(path(format!(
                "/app/api/projects/{project}/participants/{row}"
            )))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(response)
            .expect(1)
            .mount_as_scoped(&server)
            .await;
        let result = Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(root.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args([
                "project",
                "participant",
                "remove",
                &row.to_string(),
                "--project",
                "acme",
                "--host",
                &host,
            ])
            .assert();
        if status == 204 {
            result.success().stdout(predicates::str::contains(expected));
        } else {
            result.failure().stderr(predicates::str::contains(expected));
        }
    }
}

#[tokio::test]
async fn participant_add_sends_only_the_person_and_surfaces_a_refusal() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let project = Uuid::now_v7();
    let person = Uuid::now_v7();
    let row = Uuid::now_v7();
    let credentials = root.path().join("credentials.json");
    std::fs::write(
        &credentials,
        serde_json::json!({"hosts":{host.clone():{
            "token":"test-token", "person_email":"lawyer@example.com", "role":"lawyer",
            "expires_at":i64::MAX
        }}})
        .to_string(),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id":project,"code":"sample"}
        ])))
        .expect(2)
        .mount(&server)
        .await;
    for (status, response) in [
        (
            201,
            serde_json::json!({"id":row,"person_id":person,"participation":"clerk"}),
        ),
        (
            404,
            serde_json::json!({"error":"not_found","message":"Project is not available"}),
        ),
    ] {
        let _mock = Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{project}/participants")))
            .and(header("authorization", "Bearer test-token"))
            .and(body_json(serde_json::json!({"person_id":person})))
            .respond_with(ResponseTemplate::new(status).set_body_json(&response))
            .expect(1)
            .mount_as_scoped(&server)
            .await;
        let result = Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(root.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args([
                "project",
                "participant",
                "add",
                &person.to_string(),
                "--project",
                "sample",
                "--host",
                &host,
            ])
            .assert();
        if status == 201 {
            let result = result.success();
            let got: serde_json::Value =
                serde_json::from_slice(&result.get_output().stdout).unwrap();
            assert_eq!(got, response);
        } else {
            result
                .failure()
                .stderr(predicates::str::contains("HTTP 404"));
        }
    }
}
