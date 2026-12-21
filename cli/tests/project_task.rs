use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{body_json, header, method, path, query_param};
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
#[allow(clippy::too_many_lines)] // One table covers the authenticated CLI-to-API contract for every Task verb.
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
    Mock::given(method("GET"))
        .and(path(format!("/app/api/projects/{project}/participants")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"person_id": assignee}])))
        .mount(&server)
        .await;

    let operations = [
        (vec!["list"], "GET", route.clone(), None, 200, tasks),
        (
            vec!["show", &task_arg],
            "GET",
            format!("{route}/{task}"),
            None,
            200,
            todo.clone(),
        ),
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
            vec![
                "update",
                &task_arg,
                "--due-on",
                "2026-12-04",
                "--clear-body",
            ],
            "PATCH",
            format!("{route}/{task}"),
            Some(json!({"due_on": "2026-12-04", "body": ""})),
            200,
            json!({"id": task, "due_on": "2026-12-04", "body": null}),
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
        (
            vec!["delete", &task_arg],
            "DELETE",
            format!("{route}/{task}"),
            None,
            204,
            Value::Null,
        ),
    ];
    for (args, verb, path_name, body, status, expected) in operations {
        let mut request = Mock::given(method(verb))
            .and(path(path_name))
            .and(header("authorization", "Bearer test-token"));
        if let Some(body) = body {
            request = request.and(body_json(body));
        }
        let reply = ResponseTemplate::new(status);
        let reply = if status == 204 {
            reply
        } else {
            reply.set_body_json(&expected)
        };
        // `create` reads the list too, to warn when an open Task has the same title.
        let calls = if args == ["list"] { 2 } else { 1 };
        request
            .respond_with(reply)
            .expect(calls)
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

async fn mount_task_list(server: &MockServer, project: Uuid, today: chrono::NaiveDate) {
    let yesterday = today.pred_opt().unwrap();
    let rows = [
        ("todo", Some(yesterday)),
        ("in_progress", Some(today)),
        ("todo", None),
        ("done", Some(yesterday)),
    ];
    Mock::given(method("GET"))
        .and(path(format!("/app/api/projects/{project}/tasks")))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tasks": rows.map(|(state, due_on)| json!({
                "id": Uuid::now_v7(), "project_id": project, "state": state, "due_on": due_on,
                "title": "Synthetic task"
            }))
        })))
        .mount(server)
        .await;
}

#[tokio::test]
async fn task_list_filters_across_participating_projects_and_reports_a_failed_read() {
    let server = MockServer::start().await;
    let host = server.uri();
    let root = tempfile::tempdir().unwrap();
    let credentials = root.path().join("credentials.json");
    std::fs::write(
        &credentials,
        json!({"hosts": {(&host): {"token": "test-token", "role": "lawyer", "expires_at": i64::MAX}}})
            .to_string(),
    )
    .unwrap();
    let first = Uuid::now_v7();
    let second = Uuid::now_v7();
    let today = chrono::Utc::now().date_naive();
    Mock::given(method("GET"))
        .and(path("/app/api/lawyer/deadline-projects"))
        .and(query_param("scope", "participating"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"scope": "participating", "projects": [
                {"id": first, "code": "first", "name": "First", "status": "open"},
                {"id": second, "code": "second", "name": "Second", "status": "open"}
            ]}),
        ))
        .mount(&server)
        .await;
    mount_task_list(&server, first, today).await;
    mount_task_list(&server, second, today).await;
    let read = |args: &[&str], code| {
        let output = Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(root.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args([
                "project",
                "task",
                "list",
                "--host",
                &host,
                "--timezone",
                "UTC",
            ])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let due = today.to_string();
    let report = read(&["--open", "--due-by", &due], 0);
    assert_eq!(report["coverage"]["expected"], 2);
    assert_eq!(report["coverage"]["read"], 2);
    assert_eq!(report["tasks"].as_array().unwrap().len(), 4);
    for project in ["first", "second"] {
        assert_eq!(
            report["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["project_code"] == project)
                .count(),
            2
        );
    }
    for (args, state) in [
        (["--overdue"].as_slice(), "todo"),
        (&["--state", "done"], "done"),
        (&["--no-due-date"], "todo"),
    ] {
        let report = read(args, 0);
        let rows = report["tasks"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row["state"] == state));
    }
    Mock::given(method("GET"))
        .and(path(format!("/app/api/projects/{second}/tasks")))
        .respond_with(ResponseTemplate::new(503))
        .with_priority(1)
        .mount(&server)
        .await;
    let partial = read(&["--open", "--due-by", &due], 1);
    assert_eq!(partial["coverage"]["expected"], 2);
    assert_eq!(partial["coverage"]["read"], 1);
    assert_eq!(partial["coverage"]["failed"], 1);
    assert_eq!(partial["tasks"].as_array().unwrap().len(), 2);
    assert!(partial["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["project_code"] == "first"));
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One site stands behind every accepted and refused --assignee form.
async fn an_assignee_is_an_email_me_or_a_uuid_of_a_project_participant() {
    let server = MockServer::start().await;
    let host = server.uri();
    let dir = tempfile::tempdir().unwrap();
    let credentials = dir.path().join("credentials.json");
    std::fs::write(
        &credentials,
        json!({"hosts": {(&host): {"token": "test-token", "role": "lawyer", "expires_at": i64::MAX}}})
            .to_string(),
    )
    .unwrap();
    let project = Uuid::now_v7();
    let task = Uuid::now_v7();
    let lawyer = Uuid::now_v7();
    let paralegal = Uuid::now_v7();
    let stranger = Uuid::now_v7();
    let route = format!("/app/api/projects/{project}");
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": project, "code": "sample-litigation"}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/auth/cli/whoami"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"email": "lawyer@example.com", "role": "lawyer", "exp": i64::MAX}),
        ))
        .mount(&server)
        .await;
    for (email, person) in [
        ("lawyer@example.com", Some(lawyer)),
        ("paralegal@example.com", Some(paralegal)),
        ("outsider@example.com", None),
    ] {
        let reply = person.map_or_else(
            || ResponseTemplate::new(404),
            |id| ResponseTemplate::new(200).set_body_json(json!({"id": id, "email": email})),
        );
        Mock::given(method("POST"))
            .and(path("/app/api/people/resolve"))
            .and(header("authorization", "Bearer test-token"))
            .and(body_json(json!({"email": email})))
            .respond_with(reply)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(format!("{route}/participants")))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"person_id": lawyer, "participation": "lawyer"},
            {"person_id": paralegal, "participation": "paralegal"}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{route}/tasks")))
        .and(body_json(json!({"title": "Draft motion", "body": null,
            "assignee_id": paralegal, "due_on": "2027-01-04"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"assignee_id": paralegal})))
        .expect(1)
        .mount(&server)
        .await;
    for person in [lawyer, paralegal] {
        Mock::given(method("POST"))
            .and(path(format!("{route}/tasks/{task}/assign")))
            .and(body_json(json!({"assignee_id": person})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"assignee_id": person})))
            .expect(1)
            .mount(&server)
            .await;
    }
    let run = |args: &[&str]| {
        Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(dir.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args([
                "project",
                "task",
                "--project",
                "sample-litigation",
                "--host",
                &host,
            ])
            .args(args)
            .assert()
    };
    let task_arg = task.to_string();
    run(&[
        "create",
        "--title",
        "Draft motion",
        "--due-on",
        "2027-01-04",
        "--assignee",
        "paralegal@example.com",
    ])
    .success();
    run(&["assign", &task_arg, "--assignee", "me"]).success();
    run(&["assign", &task_arg, "--assignee", &paralegal.to_string()]).success();
    for refused in ["outsider@example.com", &stranger.to_string()] {
        run(&["assign", &task_arg, "--assignee", refused])
            .failure()
            .stderr(predicate::str::contains(format!(
                "`{refused}` is not a participant on Project sample-litigation"
            )));
    }
    run(&["assign", &task_arg, "--assignee", "Paralegal"])
        .failure()
        .stderr(predicate::str::contains(
            "an email address, `me`, or a Person UUID",
        ));
    server.verify().await;
}
