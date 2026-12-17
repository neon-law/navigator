//! `navigator project efiling` against a fake portal: an acceptance email files
//! its conformed copy through the document upload door and links it to the
//! transaction, and a notification-only email records `unknown` without
//! uploading anything. No test leaves the loopback mock server.
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;
use uuid::Uuid;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/efiling")
        .join(name)
}

struct Harness {
    server: MockServer,
    root: TempDir,
    credentials: PathBuf,
    project_id: Uuid,
}

async fn harness(existing: Value) -> Harness {
    let server = MockServer::start().await;
    let root = TempDir::new().unwrap();
    let credentials = root.path().join("credentials.json");
    std::fs::write(
        &credentials,
        json!({"hosts":{server.uri():{
            "token":"test-token", "person_email":"lawyer@example.com", "role":"lawyer",
            "expires_at":i64::MAX
        }}})
        .to_string(),
    )
    .unwrap();
    let project_id = Uuid::now_v7();
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": project_id, "code": "acme"}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/app/api/projects/{project_id}/efilings")))
        .respond_with(ResponseTemplate::new(200).set_body_json(existing))
        .mount(&server)
        .await;
    Harness {
        server,
        root,
        credentials,
        project_id,
    }
}

impl Harness {
    fn run(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        let host = self.server.uri();
        let mut full = args.to_vec();
        full.extend(["--project", "acme", "--host", host.as_str()]);
        Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(self.root.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &self.credentials)
            .args(full)
            .assert()
    }

    async fn mount_upload(&self, conformed_id: Uuid) {
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{}/documents",
                self.project_id
            )))
            .and(body_partial_json(json!({
                "kind": "filing",
                "content_type": "application/pdf",
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "kind": "filing", "visibility": "internal",
                "current_version": {
                    "version": 1, "asset_id": conformed_id,
                    "created_at": "2026-10-06T16:20:00Z",
                    "sha256": "0".repeat(64), "size_bytes": 10
                }
            })))
            .expect(1)
            .mount(&self.server)
            .await;
    }

    async fn mount_record(&self, stored: &Value) {
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{}/efilings",
                self.project_id
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(stored))
            .expect(1)
            .mount(&self.server)
            .await;
    }

    async fn posted(&self, suffix: &str) -> Vec<Value> {
        self.server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request: &&Request| {
                request.method.as_str() == "POST" && request.url.path().ends_with(suffix)
            })
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect()
    }
}

#[tokio::test]
async fn listing_filing_transactions_preserves_separate_filing_and_acceptance_dates() {
    let rows = json!([{
        "transaction_id": "SAMPLE-42",
        "status": "accepted",
        "filed_on": "2026-12-04",
        "accepted_on": "2026-12-07"
    }]);
    let harness = harness(rows.clone()).await;
    let output = harness
        .run(&["project", "efiling", "list"])
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(serde_json::from_slice::<Value>(&output).unwrap(), rows);
    assert!(harness
        .server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method.as_str() == "GET"));
}

#[tokio::test]
async fn settling_a_reviewed_filing_fee_posts_the_exact_charge_and_prints_its_receipt() {
    let harness = harness(json!([])).await;
    let envelope = "SYNTHETIC-ENVELOPE";
    let account = Uuid::now_v7();
    let transaction = Uuid::now_v7();
    let receipt = json!({"cost_id": Uuid::now_v7(), "envelope": envelope});
    Mock::given(method("POST"))
        .and(path(format!("/app/api/projects/{}/efilings/settle-fee", harness.project_id)))
        .and(header("authorization", "Bearer test-token"))
        .and(body_partial_json(json!({
            "envelope": envelope, "account_id": account, "transaction_id": transaction, "confirm": true
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(&receipt))
        .expect(1)
        .mount(&harness.server)
        .await;
    let args = [
        "project",
        "efiling",
        "settle-fee",
        "--envelope",
        envelope,
        "--account",
        &account.to_string(),
        "--transaction",
        &transaction.to_string(),
    ];
    harness.run(&args).failure();
    assert!(harness.server.received_requests().await.unwrap().is_empty());
    let mut confirmed = args.to_vec();
    confirmed.push("--confirm");
    let output = harness
        .run(&confirmed)
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(serde_json::from_slice::<Value>(&output).unwrap(), receipt);
}

#[test]
fn staged_pdf_readback_reports_good_files_and_returns_failure_for_missing_or_invalid_files() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("2026.12.04_synthetic-notice.pdf");
    let missing = root.path().join("absent.pdf");
    let invalid = root.path().join("invalid.pdf");
    let bytes = pdf::render("Synthetic filing for readback").unwrap();
    std::fs::write(&file, &bytes).unwrap();
    std::fs::write(&invalid, b"this is not a PDF").unwrap();
    let output = Command::cargo_bin("navigator")
        .unwrap()
        .args(["project", "efiling", "files"])
        .args([&file, &missing, &invalid])
        .assert()
        .failure()
        .get_output()
        .clone();
    let row = format!(
        "{} · 1 page(s) · SHA-256 {} · {} bytes",
        file.display(),
        model::documents::sha256_hex(&bytes),
        bytes.len()
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), row);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("absent.pdf"), "{error}");
    assert_eq!(error.matches("navigator project efiling files").count(), 2);
    assert_eq!(std::fs::read(file).unwrap(), bytes);
}

#[test]
fn prepare_refuses_an_unverified_code_or_a_notice_without_service_addresses() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("navigator.yaml"),
        "project:\n  name: sample\n  host: navigator.example.test\nmatter:\n  court: [Eighth Judicial District Court, Clark County, Nevada]\n  case_number: D-26-SAMPLE\n  counsel:\n    name: Synthetic Counsel\n    appears_for: Synthetic Petitioner\n").unwrap();
    let lead = "2026.12.04_notice.pdf";
    std::fs::write(
        root.path().join(lead),
        pdf::render("Synthetic notice for case D-26-SAMPLE").unwrap(),
    )
    .unwrap();
    let ineligible = "no-address.eml";
    std::fs::write(root.path().join(ineligible),
        b"From: Provider <notices@example.test>\r\nSubject: Notification of Service\r\n\r\neFileNV\r\nCase Number: D-26-SAMPLE\r\nService Contact: missing-address\r\n").unwrap();
    for (code, reason) in [
        ("SYNTHETIC-CODE", "profile verifies these filing codes"),
        ("NCFN", "names no service contacts"),
    ] {
        Command::cargo_bin("navigator")
            .unwrap()
            .current_dir(root.path())
            .args([
                "project",
                "efiling",
                "prepare",
                lead,
                "--code",
                code,
                "--description",
                "Synthetic notice",
                "--submission-date",
                "2026-12-04",
                "--service-notice",
                ineligible,
            ])
            .assert()
            .failure()
            .stderr(predicates::str::contains(reason));
    }
}

#[tokio::test]
async fn an_acceptance_email_files_its_conformed_copy_and_links_it() {
    let harness = harness(json!([])).await;
    let submitted = Uuid::now_v7();
    let conformed = Uuid::now_v7();
    harness.mount_upload(conformed).await;
    let stored = json!({"transaction_id": "EX-20261005-0042", "status": "accepted"});
    harness.mount_record(&stored).await;
    let email = fixture("accepted.eml");
    let submitted_arg = submitted.to_string();

    let output = harness
        .run(&[
            "project",
            "efiling",
            "record",
            email.to_str().unwrap(),
            "--submitted",
            &submitted_arg,
        ])
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(serde_json::from_slice::<Value>(&output).unwrap(), stored);

    let uploads = harness.posted("/documents").await;
    assert_eq!(uploads.len(), 1);
    assert_eq!(uploads[0]["slug"], "efilings/EX-20261005-0042.pdf");
    assert_eq!(uploads[0]["filename"], "EX-20261005-0042.pdf");
    assert_eq!(uploads[0]["metadata"]["filed_on"], "2026-10-05");
    assert_eq!(
        uploads[0]["metadata"]["submitted_document_id"],
        submitted_arg
    );

    let records = harness.posted("/efilings").await;
    assert_eq!(
        records,
        vec![json!({
            "transaction_id": "EX-20261005-0042",
            "status": "accepted",
            "efsp": "Example EFSP",
            "court": "Superior Court of California, County of Example",
            "case_number": "26EXCV00042",
            "submitted_document_id": submitted_arg,
            "filed_on": "2026-10-05",
            "filed_at": "10/05/2026 4:59 PM",
            "accepted_on": "2026-10-06",
            "conformed_document_id": conformed.to_string(),
            "served": false,
        })]
    );
    harness.server.verify().await;
}

#[tokio::test]
async fn a_notification_only_email_records_unknown_and_uploads_nothing() {
    let harness = harness(json!([])).await;
    harness
        .mount_record(&json!({
            "transaction_id": "EX-20261005-0044",
            "status": "unknown",
            "note": "status unknown — log in to the EFSP to read it"
        }))
        .await;
    let email = fixture("notification.eml");

    harness
        .run(&["project", "efiling", "record", email.to_str().unwrap()])
        .success();

    assert!(harness.posted("/documents").await.is_empty());
    let records = harness.posted("/efilings").await;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["status"], "unknown");
    assert_eq!(records[0]["transaction_id"], "EX-20261005-0044");
    assert!(records[0].get("filed_on").is_none());
    assert!(records[0].get("conformed_document_id").is_none());
}

#[tokio::test]
async fn a_reviewed_acceptance_completes_the_named_filing_deadline_after_the_record() {
    let harness = harness(json!([])).await;
    let deadline = Uuid::now_v7();
    harness
        .mount_record(&json!({"transaction_id": "EX-20261005-0044", "status": "accepted"}))
        .await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/app/api/projects/{}/deadlines/{deadline}/triage",
            harness.project_id
        )))
        .and(body_partial_json(json!({
            "action": "complete", "filing": "EX-20261005-0044", "confirmed": true
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": deadline, "status": "complete"})),
        )
        .expect(1)
        .mount(&harness.server)
        .await;
    let email = fixture("notification.eml");
    let output = harness
        .run(&[
            "project",
            "efiling",
            "record",
            email.to_str().unwrap(),
            "--portal-status",
            "accepted",
            "--accepted-on",
            "2026-10-05",
            "--portal-transaction",
            "EX-20261005-0044",
            "--efsp",
            "Journal Technologies",
            "--court",
            "Example Superior Court",
            "--case-number",
            "EXAMPLE-42",
            "--complete-deadline",
            &deadline.to_string(),
            "--confirm-deadline",
        ])
        .success()
        .get_output()
        .stdout
        .clone();
    let result: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(result["completed_deadline"]["status"], "complete");
    let routes: Vec<_> = harness
        .server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|request| request.method.as_str() == "POST")
        .map(|request| request.url.path().to_owned())
        .collect();
    assert_eq!(
        routes,
        [
            format!("/app/api/projects/{}/efilings", harness.project_id),
            format!(
                "/app/api/projects/{}/deadlines/{deadline}/triage",
                harness.project_id
            ),
        ]
    );
}

#[tokio::test]
async fn deadline_completion_refusal_keeps_the_recorded_acceptance_visible_for_retry() {
    let harness = harness(json!([])).await;
    let deadline = Uuid::now_v7();
    let filing = "EX-20261005-0044";
    harness
        .mount_record(&json!({"transaction_id": filing, "status": "accepted"}))
        .await;
    let deadline_path = format!(
        "/app/api/projects/{}/deadlines/{deadline}/triage",
        harness.project_id
    );
    Mock::given(method("POST"))
        .and(path(deadline_path))
        .and(body_partial_json(
            json!({"action":"complete","filing":filing,"confirmed":true}),
        ))
        .respond_with(
            ResponseTemplate::new(503)
                .set_body_json(json!({"error":"synthetic deadline unavailable"})),
        )
        .expect(1)
        .mount(&harness.server)
        .await;
    let email = fixture("notification.eml");
    harness
        .run(&[
            "project",
            "efiling",
            "record",
            email.to_str().unwrap(),
            "--portal-status",
            "accepted",
            "--accepted-on",
            "2026-10-05",
            "--complete-deadline",
            &deadline.to_string(),
            "--confirm-deadline",
        ])
        .failure()
        .stderr(predicates::str::contains(
            "was recorded; review the Deadline completion before retrying",
        ));
    let recorded = harness.posted("/efilings").await;
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["status"], "accepted");
    assert!(harness.posted("/documents").await.is_empty());
}

#[tokio::test]
async fn a_portal_outcome_for_a_different_transaction_is_refused_before_recording() {
    let harness = harness(json!([])).await;
    let email = fixture("notification.eml");
    harness
        .run(&[
            "project",
            "efiling",
            "record",
            email.to_str().unwrap(),
            "--portal-status",
            "accepted",
            "--portal-transaction",
            "EX-OTHER-0001",
            "--accepted-on",
            "2026-10-05",
            "--efsp",
            "Journal Technologies",
            "--court",
            "Example Superior Court",
            "--case-number",
            "EXAMPLE-42",
        ])
        .failure()
        .stderr(predicates::str::contains(
            "portal transaction does not match the notification",
        ));
    assert!(harness.posted("/efilings").await.is_empty());
}

#[tokio::test]
async fn a_portal_outcome_cannot_replace_the_transactions_case_court_or_provider() {
    let harness = harness(json!([{
        "transaction_id": "EX-20261005-0044",
        "status": "unknown",
        "efsp": "Journal Technologies",
        "court": "Example Superior Court",
        "case_number": "EXAMPLE-42",
    }]))
    .await;
    let email = fixture("notification.eml");
    for (flag, value, diagnostic) in [
        ("--case-number", "EXAMPLE-99", "recorded in case EXAMPLE-42"),
        ("--court", "Other Court", "has a different court"),
        ("--efsp", "Other Provider", "has a different efsp"),
    ] {
        harness
            .run(&[
                "project",
                "efiling",
                "record",
                email.to_str().unwrap(),
                "--portal-status",
                "accepted",
                "--portal-transaction",
                "EX-20261005-0044",
                "--accepted-on",
                "2026-10-05",
                flag,
                value,
            ])
            .failure()
            .stderr(predicates::str::contains(diagnostic));
    }
    assert!(harness.posted("/efilings").await.is_empty());
    assert!(harness.posted("/documents").await.is_empty());
}

#[tokio::test]
async fn a_filed_date_on_a_pending_email_is_refused_before_any_request() {
    let harness = harness(json!([])).await;
    let email = fixture("notification.eml");

    harness
        .run(&[
            "project",
            "efiling",
            "record",
            email.to_str().unwrap(),
            "--filed-on",
            "2026-10-05",
        ])
        .failure();

    assert!(harness.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_conformed_copy_with_no_submitted_version_is_refused_before_upload() {
    let harness = harness(json!([])).await;
    let email = fixture("accepted.eml");

    harness
        .run(&["project", "efiling", "record", email.to_str().unwrap()])
        .failure();

    assert!(harness.posted("/documents").await.is_empty());
    assert!(harness.posted("/efilings").await.is_empty());
}

fn stamped_pdf(root: &Path) -> PathBuf {
    let file = root.join("stamped-motion.pdf");
    std::fs::write(
        &file,
        b"%PDF-1.4\n% Synthetic stamped copy for tests.\n%%EOF\n",
    )
    .unwrap();
    file
}

#[tokio::test]
async fn pairing_a_judge_signed_return_links_it_and_flags_the_entered_order() {
    let submitted = Uuid::now_v7();
    let harness = harness(json!([{
        "transaction_id": "EX-20261005-0045",
        "status": "submitted",
        "submitted_document_id": submitted,
    }]))
    .await;
    let conformed = Uuid::now_v7();
    harness.mount_upload(conformed).await;
    let stored = json!({"transaction_id": "EX-20261005-0045", "status": "accepted"});
    harness.mount_record(&stored).await;
    let file = stamped_pdf(harness.root.path());

    harness
        .run(&[
            "project",
            "efiling",
            "pair",
            file.to_str().unwrap(),
            "--transaction",
            "EX-20261005-0045",
            "--filed-on",
            "2026-10-05",
            "--judge-signed",
        ])
        .success();

    let uploads = harness.posted("/documents").await;
    assert_eq!(uploads.len(), 1);
    assert_eq!(uploads[0]["slug"], "efilings/EX-20261005-0045.pdf");
    assert_eq!(uploads[0]["kind"], "filing");
    assert_eq!(
        uploads[0]["metadata"]["submitted_document_id"],
        submitted.to_string()
    );
    let records = harness.posted("/efilings").await;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["status"], "accepted");
    assert_eq!(records[0]["filed_on"], "2026-10-05");
    assert_eq!(records[0]["conformed_document_id"], conformed.to_string());
    assert_eq!(records[0]["needs_entered_order"], true);
    harness.server.verify().await;
}

#[tokio::test]
async fn pairing_against_a_rejected_transaction_is_refused_before_upload() {
    let harness = harness(json!([{
        "transaction_id": "EX-20261005-0043",
        "status": "rejected",
        "submitted_document_id": Uuid::now_v7(),
    }]))
    .await;
    let file = stamped_pdf(harness.root.path());

    harness
        .run(&[
            "project",
            "efiling",
            "pair",
            file.to_str().unwrap(),
            "--transaction",
            "EX-20261005-0043",
            "--filed-on",
            "2026-10-05",
        ])
        .failure();

    assert!(harness.posted("/documents").await.is_empty());
    assert!(harness.posted("/efilings").await.is_empty());
}

#[tokio::test]
async fn pairing_without_a_filed_date_is_refused_before_any_request() {
    let harness = harness(json!([])).await;
    let file = stamped_pdf(harness.root.path());

    harness
        .run(&[
            "project",
            "efiling",
            "pair",
            file.to_str().unwrap(),
            "--transaction",
            "EX-20261005-0045",
        ])
        .failure();

    assert!(harness.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_portal_rejection_records_the_clerks_reason_and_flags_the_case_companions() {
    let harness = harness(json!([
        {"transaction_id": "2612020101", "status": "accepted", "case_number": "26EXCV00701"},
        {"transaction_id": "2612020103", "status": "submitted", "case_number": "26EXCV00701"},
        {"transaction_id": "2612020104", "status": "accepted", "case_number": "26EXCV00702"},
    ]))
    .await;
    let stored = json!({
        "transaction_id": "2612020102", "status": "rejected", "case_number": "26EXCV00701"
    });
    harness.mount_record(&stored).await;
    let email = fixture("journal-notification.eml");
    let reason = "The caption on page 1 does not match the case title.  Correct and resubmit.";

    let output = harness
        .run(&[
            "project",
            "efiling",
            "record",
            email.to_str().unwrap(),
            "--efsp",
            "Journal Technologies",
            "--case-number",
            "26EXCV00701",
            "--portal-status",
            "rejected",
            "--reason",
            reason,
        ])
        .success()
        .get_output()
        .clone();

    let records = harness.posted("/efilings").await;
    assert_eq!(
        records,
        vec![json!({
            "transaction_id": "2612020102",
            "status": "rejected",
            "served": false,
            "efsp": "Journal Technologies",
            "case_number": "26EXCV00701",
            "note": reason,
        })]
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("no Docket Entry: transaction 2612020102 was rejected"));
    assert!(stderr.contains("flag: transaction 2612020101 in case 26EXCV00701 is already accepted"));
    assert!(stderr.contains("flag: transaction 2612020103 in case 26EXCV00701 is still waiting"));
    assert!(!stderr.contains("2612020104"), "{stderr}");
    let requests = harness.server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|request| !request.url.path().contains("docket")),
        "a rejection creates no Docket Entry"
    );
    harness.server.verify().await;
}

#[tokio::test]
async fn a_portal_acceptance_records_its_date_and_each_partys_portal_service() {
    let harness = harness(json!([])).await;
    harness
        .mount_record(&json!({"transaction_id": "2612020101", "status": "accepted"}))
        .await;
    let email = fixture("journal-confirmation.eml");

    let output = harness
        .run(&[
            "project",
            "efiling",
            "record",
            email.to_str().unwrap(),
            "--portal-status",
            "accepted",
            "--accepted-on",
            "2026-12-03",
            "--portal-served",
            "Plaintiff Alpha",
            "--portal-not-served",
            "Defendant Beta",
        ])
        .success()
        .get_output()
        .clone();

    let records = harness.posted("/efilings").await;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["status"], "accepted");
    assert_eq!(records[0]["accepted_on"], "2026-12-03");
    assert!(records[0].get("note").is_none());
    assert_eq!(
        records[0]["party_service"],
        json!([
            {"party": "Plaintiff Alpha", "served": true},
            {"party": "Defendant Beta", "served": false},
        ])
    );
    assert!(!String::from_utf8(output.stderr).unwrap().contains("flag:"));
    assert!(harness.posted("/documents").await.is_empty());
}

#[tokio::test]
async fn a_portal_decision_without_its_reason_or_date_is_refused_before_any_request() {
    let harness = harness(json!([])).await;
    let email = fixture("journal-notification.eml");
    for args in [
        &["--portal-status", "rejected"][..],
        &["--portal-status", "accepted"],
        &[
            "--portal-status",
            "accepted",
            "--accepted-on",
            "2026-12-03",
            "--reason",
            "x",
        ],
        &[
            "--portal-served",
            "Party One",
            "--portal-not-served",
            "party one",
        ],
    ] {
        let mut full = vec!["project", "efiling", "record", email.to_str().unwrap()];
        full.extend(args);
        harness.run(&full).failure();
    }
    assert!(harness.server.received_requests().await.unwrap().is_empty());
}
