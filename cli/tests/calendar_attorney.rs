//! Attorney Calendar verbs talk to the site and fail closed on an unreadable calendar.

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn credentials(root: &std::path::Path, host: &str) -> std::path::PathBuf {
    let credentials = root.join("credentials.json");
    std::fs::write(
        &credentials,
        json!({"hosts": {host: {
            "token": "test-token",
            "person_email": "ada@example.com",
            "role": "lawyer",
            "expires_at": i64::MAX
        }}})
        .to_string(),
    )
    .unwrap();
    credentials
}

#[tokio::test]
async fn participant_calendar_access_uses_the_requested_firm_and_person() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let credentials = credentials(root.path(), &host);
    let firm = uuid::Uuid::now_v7().to_string();
    let person = uuid::Uuid::now_v7().to_string();
    Mock::given(method("POST"))
        .and(path("/app/api/calendars/participant-access"))
        .and(body_json(
            json!({"firm_id": firm, "person_id": person, "project_code": null, "apply": false}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "projects": [{"project": "sample-litigation", "eligibility": "project_role_mismatch"}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", credentials)
        .args([
            "calendar",
            "participant-access",
            "--firm",
            &firm,
            "--person",
            &person,
            "--host",
            &host,
        ])
        .assert()
        .success()
        .stdout(predicates::str::contains("project_role_mismatch"));

    Command::cargo_bin("navigator")
        .unwrap()
        .args([
            "calendar",
            "participant-access",
            "--firm",
            &firm,
            "--person",
            &person,
            "--apply",
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("--project"));
}

#[tokio::test]
async fn freebusy_exits_nonzero_when_a_calendar_is_unreadable() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let credentials = credentials(root.path(), &host);
    let body = json!({
        "busy": [],
        "unreadable": [{
            "email": "ada@example.com",
            "role": "lawyer",
            "calendar_id": "ada@example.com",
            "missing": "share"
        }]
    });
    Mock::given(method("POST"))
        .and(path("/app/api/calendars/freebusy"))
        .and(header("authorization", "Bearer test-token"))
        .and(body_json(json!({
            "project_code": "sample-litigation",
            "start": "2026-11-01T15:00:00Z",
            "end": "2026-11-01T16:00:00Z",
            "attorneys": ["ada@example.com"]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(&body))
        .expect(1)
        .mount(&server)
        .await;

    let output = Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
        .args([
            "calendar",
            "freebusy",
            "--project",
            "sample-litigation",
            "--host",
            &host,
            "--start",
            "2026-11-01T15:00:00Z",
            "--end",
            "2026-11-01T16:00:00Z",
            "--attorney",
            "ada@example.com",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["unreadable"][0]["missing"],
        "share"
    );
    server.verify().await;
}

#[tokio::test]
async fn check_exits_zero_only_when_the_window_is_clear() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let credentials = credentials(root.path(), &host);
    Mock::given(method("POST"))
        .and(path("/app/api/calendars/check"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "clear": true,
            "overlaps": [],
            "duplicates": [],
            "unreadable": []
        })))
        .expect(1)
        .mount(&server)
        .await;

    Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
        .args([
            "calendar",
            "check",
            "--host",
            &host,
            "--start",
            "2026-11-01T15:00:00Z",
            "--end",
            "2026-11-01T16:00:00Z",
        ])
        .assert()
        .success();
    server.verify().await;
}

#[tokio::test]
async fn personal_calendar_keeps_its_scope_inside_a_project_checkout() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let credentials = credentials(root.path(), &host);
    std::fs::write(
        root.path().join("navigator.yaml"),
        "version: 26.11.21\nproject:\n  name: sample-matter\n  host: other.example.com\n",
    )
    .unwrap();
    Mock::given(method("POST"))
        .and(path("/app/api/calendars/events"))
        .and(body_json(json!({
            "start": "2026-11-01T15:00:00Z",
            "end": "2026-11-02T15:00:00Z"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/app/api/calendars/check"))
        .and(body_json(json!({
            "project_code": null,
            "personal": true,
            "start": "2026-11-01T15:00:00Z",
            "end": "2026-11-01T16:00:00Z",
            "attorneys": []
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"clear": true})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/app/api/calendars/access"))
        .and(header("authorization", "Bearer test-token"))
        .and(body_json(json!({ "personal": true })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "attorneys": [{"email": "ada@example.com", "calendars": []}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    for args in [
        vec!["calendar", "--start", "2026-11-01T15:00:00Z"],
        vec![
            "calendar",
            "check",
            "--start",
            "2026-11-01T15:00:00Z",
            "--end",
            "2026-11-01T16:00:00Z",
        ],
        vec!["calendar", "access"],
    ] {
        Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(root.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args(args)
            .assert()
            .success();
    }
    std::fs::write(
        &credentials,
        json!({"hosts": {host: {
            "token": "second-token",
            "person_email": "grace@example.com",
            "role": "lawyer",
            "expires_at": i64::MAX
        }}})
        .to_string(),
    )
    .unwrap();
    let second_report = json!({
        "attorneys": [{"email": "grace@example.com", "calendars": []}]
    });
    Mock::given(method("POST"))
        .and(path("/app/api/calendars/access"))
        .and(header("authorization", "Bearer second-token"))
        .and(body_json(json!({ "personal": true })))
        .respond_with(ResponseTemplate::new(200).set_body_json(&second_report))
        .expect(1)
        .mount(&server)
        .await;
    let output = Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
        .args(["calendar", "access"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        second_report
    );
    server.verify().await;
}

#[tokio::test]
async fn project_calendar_events_resolve_the_checkout_and_explicit_project() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let credentials = credentials(root.path(), &host);
    std::fs::write(
        root.path().join("navigator.yaml"),
        format!("version: 26.11.21\nproject:\n  name: sample-matter\n  host: {host}\n"),
    )
    .unwrap();
    for project in ["sample-matter", "explicit-matter"] {
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/events"))
            .and(body_json(json!({
                "project_code": project,
                "start": "2026-11-01T15:00:00Z",
                "end": "2026-11-02T15:00:00Z"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
    }
    let child = root.path().join("documents");
    std::fs::create_dir(&child).unwrap();
    for extra in [vec![], vec!["events", "--project", "explicit-matter"]] {
        Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(&child)
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args(["project", "calendar"])
            .args(extra)
            .args(["--start", "2026-11-01T15:00:00Z"])
            .assert()
            .success();
    }
    server.verify().await;
}

async fn mount_agenda_tasks(server: &MockServer, project: uuid::Uuid) -> String {
    Mock::given(method("GET"))
        .and(path("/app/api/lawyer/deadline-projects"))
        .and(query_param("scope", "participating"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"scope": "participating", "projects": [
                {"id": project, "code": "sample-matter", "name": "Sample Matter", "status": "open"}
            ]}),
        ))
        .with_priority(6)
        .mount(server)
        .await;
    let task_route = format!("/app/api/projects/{project}/tasks");
    let task = |title, state, due_on| {
        json!({
            "id": uuid::Uuid::new_v4(), "project_id": project, "title": title, "state": state,
            "due_on": due_on, "assignee_id": uuid::Uuid::nil(),
            "blocker": {"next_action": "Confirm the synthetic exhibits"}
        })
    };
    Mock::given(method("GET"))
        .and(path(task_route.clone()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tasks": [
            task("Synthetic task due today", "todo", Some("2099-03-08")),
            task("Synthetic overdue task", "in_progress", Some("2099-03-07")),
            task("Unscheduled synthetic task", "todo", None),
            task("Completed synthetic task", "done", Some("2099-03-08"))
        ]})))
        .with_priority(2)
        .mount(server)
        .await;
    task_route
}

#[tokio::test]
async fn dated_agenda_keeps_deadlines_when_calendar_access_is_missing() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let credentials = credentials(root.path(), &host);
    let project = uuid::Uuid::new_v4();
    Mock::given(method("GET"))
        .and(path("/app/api/lawyer/deadline-projects"))
        .and(query_param("include_deadlines", "true"))
        .and(query_param("scope", "participating"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "scope": "participating",
            "project_scheduling_policies": {(project.to_string()): [15, "17:00:00"]},
            "projects": [{"id": project, "code": "sample-matter", "name": "Sample Matter", "status": "open"}],
            "deadlines": [{"id": uuid::Uuid::new_v4(), "project_id": project, "title": "Synthetic hearing",
             "due_at": "2099-03-08T15:00:00Z", "status": "open", "category": "hearing",
             "owner_person_id": "00000000-0000-0000-0000-000000000001",
             "description": "Review the draft before appearing.\nGmail draft ID: r-synthetic_review\nGmail API draft ID: r-synthetic_review.\nGmail draft ID: not a draft ID"}]
        })))
        .mount(&server)
        .await;
    let task_route = mount_agenda_tasks(&server, project).await;
    Mock::given(method("POST"))
        .and(path("/app/api/calendars/events"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "unreadable": [{"missing": "scope"}]
        })))
        .mount(&server)
        .await;
    let agenda = |command_name| {
        let mut command = Command::cargo_bin("navigator").unwrap();
        command
            .current_dir(root.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args([
                command_name,
                "--host",
                &host,
                "--date",
                "2099-03-08",
                "--timezone",
                "UTC",
            ]);
        command
    };
    let output = agenda("agenda").arg("--json").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["entries"][0]["title"], "Synthetic hearing");
    assert_eq!(
        report["entries"][0]["gmail_draft_ids"],
        json!(["r-synthetic_review"])
    );
    assert_eq!(report["entries"].as_array().unwrap().len(), 2);
    assert_eq!(report["entries"][1]["kind"], "task");
    assert_eq!(report["entries"][1]["title"], "Synthetic task due today");
    assert_eq!(report["entries"][1]["project_code"], "sample-matter");
    assert_eq!(
        report["entries"][1]["assignee_id"],
        uuid::Uuid::nil().to_string()
    );
    assert_eq!(
        report["entries"][1]["url"],
        format!("{host}/app/projects/sample-matter/tasks")
    );
    assert_eq!(report["overdue"][0]["title"], "Synthetic overdue task");
    assert_eq!(
        report["undated_tasks"],
        json!([
            {"project_code": "sample-matter", "project_id": project, "count": 1}
        ])
    );
    assert_eq!(report["coverage"]["tasks"]["read"], 1);
    assert_eq!(report["coverage"]["deadlines"]["complete"], true);
    assert_eq!(
        report["coverage"]["calendar"]["detail"]["unreadable"][0]["missing"],
        "scope"
    );
    let text = String::from_utf8(agenda("calendar").output().unwrap().stdout).unwrap();
    assert!(text.contains("Court • Synthetic hearing"));
    assert!(text.contains("Gmail draft ID: r-synthetic_review"));
    assert!(text.contains("Owner: 00000000-0000-0000-0000-000000000001"));
    assert!(text.contains("Next action: Confirm the synthetic exhibits"));
    assert!(text.contains("Assignee: 00000000-0000-0000-0000-000000000000"));
    assert!(
        text.find("Synthetic hearing").unwrap() < text.find("Synthetic task due today").unwrap()
    );
    assert!(text.contains("Incomplete coverage"));

    Mock::given(method("GET"))
        .and(path(task_route))
        .respond_with(ResponseTemplate::new(503))
        .with_priority(1)
        .mount(&server)
        .await;
    let failed = agenda("calendar").arg("--json").output().unwrap();
    assert_eq!(failed.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(report["entries"][0]["title"], "Synthetic hearing");
    assert_eq!(report["coverage"]["tasks"]["failed"], 1);
    assert_eq!(report["coverage"]["tasks"]["complete"], false);
}

#[tokio::test]
async fn search_returns_project_events_and_unmirrored_deadlines_when_personal_read_fails() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let credentials = credentials(root.path(), &host);
    let start = "2099-03-08T15:00:00Z";
    let end = "2099-03-08T16:00:00Z";
    let project = uuid::Uuid::new_v4();
    for (request, response) in [
        (
            json!({"start": start, "end": end}),
            json!({"unreadable":[{"missing":"scope"}]}),
        ),
        (
            json!({"start": start, "end": end, "project_code":"sample-matter"}),
            json!([{"id":"shared", "summary":"Synthetic appointment", "start":{"dateTime":start}, "end":{"dateTime":end}}]),
        ),
    ] {
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/events"))
            .and(header("authorization", "Bearer test-token"))
            .and(body_json(request))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET")).and(path("/app/api/lawyer/deadline-projects"))
        .and(header("authorization","Bearer test-token")).and(query_param("include_deadlines","true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
          "projects":[{"id":project,"name":"Sample Matter","code":"sample-matter","status":"open"}],
          "deadlines":[{"id":uuid::Uuid::new_v4(),"project_id":project,"due_at":start,"title":"File response","status":"open"},
                       {"id":uuid::Uuid::new_v4(),"project_id":project,"due_at":end,"title":"Outside window","status":"open"}]
        }))).expect(1).mount(&server).await;
    let output = Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", credentials)
        .args([
            "calendar",
            "search",
            "--project",
            "sample-matter",
            "--start",
            start,
            "--end",
            end,
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["personal"]["unreadable"][0]["missing"], "scope");
    assert_eq!(report["project"][0]["id"], "shared");
    assert_eq!(report["deadlines"].as_array().unwrap().len(), 1);
    assert_eq!(report["deadlines"][0]["title"], "File response");
}

#[tokio::test]
async fn deadline_reports_require_confirmed_participation_scope() {
    for (confirmed, hearing_policy) in [(false, false), (true, false), (true, true)] {
        let server = MockServer::start().await;
        let root = TempDir::new().unwrap();
        let host = server.uri();
        let credentials = credentials(root.path(), &host);
        let first = uuid::Uuid::new_v4();
        let second = uuid::Uuid::new_v4();
        let mut dashboard = json!({
            "projects": [{"id": first, "name": "Synthetic First", "code": "first-firm-project", "status": "open"}],
            "deadlines": [{"id": uuid::Uuid::new_v4(), "project_id": first, "title": "Synthetic response",
                "due_at": "2099-03-08T15:00:00Z", "status": "open", "category": "internal"}]
        });
        if confirmed {
            let mut participating = dashboard.clone();
            participating["scope"] = json!("participating");
            set_calendar_policies(&mut participating, first, second, hearing_policy);
            participating["projects"].as_array_mut().unwrap().push(json!({
                "id": second, "name": "Synthetic Second", "code": "second-firm-project", "status": "open"
            }));
            participating["deadlines"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "id": uuid::Uuid::new_v4(), "project_id": second, "title": "Synthetic hearing",
                    "due_at": "2099-03-08T16:00:00Z", "status": "open", "category": "hearing"
                }));
            Mock::given(method("GET"))
                .and(path("/app/api/lawyer/deadline-projects"))
                .and(query_param("scope", "participating"))
                .and(query_param("include_deadlines", "true"))
                .respond_with(ResponseTemplate::new(200).set_body_json(participating))
                .with_priority(1)
                .mount(&server)
                .await;
            dashboard["scope"] = json!("dashboard");
        }
        Mock::given(method("GET"))
            .and(path("/app/api/lawyer/deadline-projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(dashboard))
            .with_priority(3)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/lawyer/deadline-projects"))
            .and(query_param("scope", "participating"))
            .and(|request: &wiremock::Request| {
                !request
                    .url
                    .query_pairs()
                    .any(|(key, _)| key == "include_deadlines")
            })
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"scope": "participating", "projects": []})),
            )
            .with_priority(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;

        let run = |args: &[&str]| {
            let output = Command::cargo_bin("navigator")
                .unwrap()
                .current_dir(root.path())
                .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
                .args(args)
                .args(["--timezone", "UTC", "--json"])
                .output()
                .unwrap();
            let report: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["complete"], confirmed, "{report}");
            assert_eq!(output.status.success(), confirmed, "{report}");
            report
        };
        let brief = run(&[
            "project",
            "deadline",
            "brief",
            "--all-hosts",
            "--due-by",
            "2099-03-08",
        ]);
        let agenda = run(&["calendar", "--host", &host, "--date", "2099-03-08"]);
        assert_deadline_coverage(
            &brief["hosts"][0]["report"],
            &agenda,
            confirmed,
            hearing_policy,
        );
    }
}

fn set_calendar_policies(
    batch: &mut Value,
    first: uuid::Uuid,
    second: uuid::Uuid,
    hearing_policy: bool,
) {
    batch["project_scheduling_policies"] = json!({
        (first.to_string()): [15, "17:00:00"],
        (second.to_string()): [45, "18:00:00"]
    });
    if hearing_policy {
        batch["project_hearing_policies"] = json!({
            (second.to_string()): {
                "remote_buffer_minutes": 25, "in_person_buffer_minutes": 75, "daily_cap": 2
            }
        });
    }
}

fn assert_deadline_coverage(brief: &Value, agenda: &Value, confirmed: bool, hearing_policy: bool) {
    for coverage in [
        &brief["coverage"],
        &agenda["coverage"]["deadlines"]["projects"],
    ] {
        assert_eq!(coverage["scope_confirmed"], confirmed);
        assert_eq!(coverage["scope_error"].as_str().is_none(), confirmed);
        assert_eq!(
            coverage["inventory_projects"],
            if confirmed { 2 } else { 1 }
        );
    }
    if confirmed {
        for report in [brief, agenda] {
            let day = &report["hearing_days"][0];
            assert_eq!(day["date"], "2099-03-08");
            assert_eq!(day["count"], 1);
            assert_eq!(day["cap"], json!(hearing_policy.then_some(2)));
        }
    }
    for rows in [&brief["deadlines"], &agenda["entries"]] {
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), if confirmed { 2 } else { 1 });
        let response = rows
            .iter()
            .find(|row| row["project_code"] == "first-firm-project")
            .unwrap();
        assert_eq!(response["submit_by"], "2099-03-08T14:45:00+00:00");
        if confirmed {
            let hearing = rows
                .iter()
                .find(|row| row["project_code"] == "second-firm-project")
                .unwrap();
            assert_eq!(hearing["title"], "Synthetic hearing");
            assert_eq!(
                hearing["busy_window"],
                json!(["2099-03-08T15:15:00+00:00", "2099-03-08T17:45:00+00:00"])
            );
        }
    }
}
