//! `navigator project communication` logs a call and prints the stored row,
//! lists the log filtered by channel, confirms a call's agreements by
//! email, and sends nothing on `--dry-run`.
use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;
use uuid::Uuid;
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn run(root: &std::path::Path, credentials: &std::path::Path, host: &str, args: &[&str]) -> Value {
    let mut full = args.to_vec();
    full.extend(["--project", "acme", "--host", host]);
    let stdout = Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root)
        .env("NAVIGATOR_CREDENTIALS_FILE", credentials)
        .args(full)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&stdout).unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn create_list_and_confirms_print_the_stored_row_and_dry_run_sends_nothing() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let project_id = Uuid::now_v7();
    let call_id = Uuid::now_v7();
    let email_id = Uuid::now_v7();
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
    let note = root.path().join("call.md");
    std::fs::write(&note, "Discussed the discovery schedule.\n").unwrap();

    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": project_id, "code": "acme"}
        ])))
        .mount(&server)
        .await;
    let call = json!({
        "id": call_id,
        "channel": "call",
        "direction": "internal",
        "call": {"direction": "outbound", "counterparty_role": "opposing_counsel"},
        "agreements": [{"text": "Responses extended to 2026-11-02", "status": "unconfirmed"}]
    });
    Mock::given(method("POST"))
        .and(path(format!(
            "/app/api/projects/{project_id}/communications"
        )))
        .and(body_partial_json(json!({
            "channel": "call",
            "direction": "outbound",
            "counterparty": "counsel@example.com",
            "role": "opposing_counsel",
            "at": "2026-10-09T15:00:00-07:00",
            "duration_minutes": 20,
            "recorded": "none",
            "meet_and_confer": "Responses to Set One",
            "agreements": ["Responses extended to 2026-11-02"],
            "body": "Discussed the discovery schedule.\n"
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(&call))
        .expect(1)
        .mount(&server)
        .await;
    let email = json!({ "id": email_id, "channel": "email_outbound", "direction": "outbound" });
    Mock::given(method("POST"))
        .and(path(format!(
            "/app/api/projects/{project_id}/communications"
        )))
        .and(body_partial_json(json!({
            "channel": "email_outbound",
            "confirms": call_id
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(&email))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/app/api/projects/{project_id}/communications"
        )))
        .and(query_param("channel", "call"))
        // The door filters server-side now, so a channel-filtered request
        // is answered with only the matching rows.
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([call.clone()])))
        .expect(1)
        .mount(&server)
        .await;

    let root = root.path();
    let create = [
        "project",
        "communication",
        "create",
        "--channel",
        "call",
        "--direction",
        "outbound",
        "--counterparty",
        "counsel@example.com",
        "--role",
        "opposing_counsel",
        "--at",
        "2026-10-09T15:00:00-07:00",
        "--duration",
        "20",
        "--meet-and-confer",
        "Responses to Set One",
        "--agreement",
        "Responses extended to 2026-11-02",
        "--body-file",
        note.to_str().unwrap(),
    ];
    let mut dry = create.to_vec();
    dry.push("--dry-run");
    let planned = run(root, &credentials, &host, &dry);
    assert_eq!(planned["role"], "opposing_counsel");
    assert_eq!(planned["agreements"][0], "Responses extended to 2026-11-02");
    assert_eq!(run(root, &credentials, &host, &create), call);

    let call_id_text = call_id.to_string();
    assert_eq!(
        run(
            root,
            &credentials,
            &host,
            &[
                "project",
                "communication",
                "create",
                "--channel",
                "email_outbound",
                "--direction",
                "outbound",
                "--counterparty",
                "counsel@example.com",
                "--at",
                "2026-10-09T16:00:00-07:00",
                "--body-file",
                note.to_str().unwrap(),
                "--confirms",
                &call_id_text,
            ],
        ),
        email
    );
    let listed = run(
        root,
        &credentials,
        &host,
        &["project", "communication", "list", "--channel", "call"],
    );
    assert_eq!(
        listed,
        json!([call]),
        "the channel filter keeps only the call"
    );
    server.verify().await;
    let posts = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.method == "POST")
        .count();
    assert_eq!(posts, 2, "a dry run makes no POST");
}

/// `list --direction/--attachments` reaches the door as query parameters
/// and the response's attachment join — asset ids, filenames, kinds —
/// surfaces in the default output (LAW-238 D3, AC10).
#[tokio::test]
async fn list_forwards_direction_and_attachments_and_prints_the_join() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let project_id = Uuid::now_v7();
    let attachment_id = Uuid::now_v7();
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

    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": project_id, "code": "acme"}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/app/api/projects/{project_id}/communications"
        )))
        .and(query_param("direction", "inbound"))
        .and(query_param("attachments", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "id": Uuid::now_v7(),
            "channel": "email_inbound",
            "direction": "inbound",
            "attachments": [{
                "asset_id": attachment_id,
                "filename": "exhibit-a.pdf",
                "kind": "unclassified"
            }]
        }])))
        .expect(1)
        .mount(&server)
        .await;

    let stdout = Command::cargo_bin("navigator")
        .unwrap()
        .current_dir(root.path())
        .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
        .args([
            "project",
            "communication",
            "list",
            "--direction",
            "inbound",
            "--attachments",
            "--project",
            "acme",
            "--host",
            &host,
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let listed: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(
        listed[0]["attachments"][0]["asset_id"],
        attachment_id.to_string()
    );
    assert_eq!(
        listed[0]["attachments"][0]["filename"], "exhibit-a.pdf",
        "the join surfaces filenames"
    );
    assert_eq!(listed[0]["attachments"][0]["kind"], "unclassified");
    server.verify().await;
}

#[tokio::test]
async fn a_reviewed_note_and_outbound_call_send_the_exact_project_and_request_id() {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let host = server.uri();
    let project = Uuid::now_v7();
    let note_id = Uuid::new_v4().to_string();
    let call_id = Uuid::new_v4().to_string();
    let credentials = root.path().join("credentials.json");
    std::fs::write(
        &credentials,
        json!({"hosts":{host.clone():{
            "token":"test-token", "person_email":"lawyer@example.test", "role":"lawyer",
            "expires_at":i64::MAX
        }}})
        .to_string(),
    )
    .unwrap();
    let note = root.path().join("reviewed-note.md");
    std::fs::write(&note, "Synthetic note reviewed by counsel.\n").unwrap();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id":project,"code":"acme"}
        ])))
        .expect(2)
        .mount(&server)
        .await;
    let receipt = json!({"channel_id":"CSYNTHETIC","timestamp":"1760000000.000001"});
    Mock::given(method("POST"))
        .and(path(format!(
            "/app/api/projects/{project}/communications/slack-note"
        )))
        .and(header("authorization", "Bearer test-token"))
        .and(body_partial_json(json!({
            "request_id":note_id,"body":"Synthetic note reviewed by counsel.\n"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(&receipt))
        .expect(1)
        .mount(&server)
        .await;
    let confirmation = json!({"communication_id":Uuid::now_v7(),"state":"requested"});
    Mock::given(method("POST"))
        .and(path(format!(
            "/app/api/projects/{project}/communications/outbound-call"
        )))
        .and(header("authorization", "Bearer test-token"))
        .and(body_partial_json(json!({
            "request_id":call_id,
            "preview": {"to":"+12025550119","record":false,"confirm_consent":false}
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(&confirmation))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        run(
            root.path(),
            &credentials,
            &host,
            &[
                "project",
                "communication",
                "slack-note",
                "--request-id",
                &note_id,
                "--body-file",
                note.to_str().unwrap(),
            ]
        ),
        receipt
    );
    assert_eq!(
        run(
            root.path(),
            &credentials,
            &host,
            &[
                "project",
                "communication",
                "call",
                "--request-id",
                &call_id,
                "--to",
                "+12025550119",
            ]
        ),
        confirmation
    );
}
