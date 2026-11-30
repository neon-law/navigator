use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn creating_a_task_requires_a_calendar_due_date() {
    Command::cargo_bin("navigator")
        .unwrap()
        .args(["project", "task", "create", "--title", "Draft motion"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--due-on"));
}

#[tokio::test]
async fn task_commands_use_the_authenticated_project_task_api() {
    let server = MockServer::start().await;
    let host = server.uri();
    let dir = tempfile::tempdir().unwrap();
    let credentials = dir.path().join("credentials.json");
    std::fs::write(
        &credentials,
        json!({"hosts": {(&host): {
            "token": "test-token", "person_email": "lawyer@example.com",
            "role": "lawyer", "expires_at": i64::MAX
        }}})
        .to_string(),
    )
    .unwrap();
    let project = Uuid::now_v7();
    let task = Uuid::now_v7();
    let assignee = Uuid::now_v7();
    let assignee_arg = assignee.to_string();
    let task_arg = task.to_string();
    let route = format!("/app/api/projects/{project}/tasks");
    let todo =
        json!({"id": task, "title": "Draft motion", "due_on": "2026-12-03", "state": "todo"});
    let in_progress = json!({"id": task, "state": "in_progress"});
    let done = json!({"id": task, "state": "done"});
    let tasks = json!({"tasks": [&todo]});
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": project, "code": "sample-litigation"}
        ])))
        .mount(&server)
        .await;

    let operations = [
        (vec!["list"], "GET", route.clone(), None, 200, tasks),
        (
            vec![
                "create",
                "--title",
                "Draft motion",
                "--due-on",
                "2026-12-03",
            ],
            "POST",
            route.clone(),
            Some(
                json!({"title": "Draft motion", "body": null, "assignee_id": null, "due_on": "2026-12-03"}),
            ),
            201,
            todo,
        ),
        (
            vec!["assign", &task_arg, "--assignee", &assignee_arg],
            "POST",
            format!("{route}/{task}/assign"),
            Some(json!({"assignee_id": assignee})),
            200,
            json!({"id": task, "assignee_id": assignee}),
        ),
        (
            vec!["assign", &task_arg, "--clear"],
            "POST",
            format!("{route}/{task}/assign"),
            Some(json!({"assignee_id": null})),
            200,
            json!({"id": task, "assignee_id": null}),
        ),
        (
            vec!["start", &task_arg],
            "POST",
            format!("{route}/{task}/transition"),
            Some(json!({"state": "in_progress"})),
            200,
            in_progress,
        ),
        (
            vec!["complete", &task_arg],
            "POST",
            format!("{route}/{task}/transition"),
            Some(json!({"state": "done"})),
            200,
            done,
        ),
    ];
    for (args, verb, path_name, body, status, expected) in operations {
        let mut request = Mock::given(method(verb))
            .and(path(path_name))
            .and(header("authorization", "Bearer test-token"));
        if let Some(body) = body {
            request = request.and(body_json(body));
        }
        request
            .respond_with(ResponseTemplate::new(status).set_body_json(&expected))
            .expect(1)
            .mount(&server)
            .await;
        let stdout = Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(dir.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args(["project", "task", "--project", "sample-litigation"])
            .args(args)
            .args(["--host", &host])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        assert_eq!(serde_json::from_slice::<Value>(&stdout).unwrap(), expected);
    }
    server.verify().await;
}
