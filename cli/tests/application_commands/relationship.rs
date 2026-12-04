//! `navigator relationship add` against a deployment's Relationship Log door.

use serde_json::json;
use uuid::Uuid;

use crate::site::Site;

fn add<'a>(subject: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["relationship", "add"];
    args.extend(["--type", "witness", "--detail", "Observed the signing"]);
    args.extend(subject);
    args
}

#[tokio::test]
async fn relationship_add_records_one_observation_on_a_project() {
    let site = Site::start().await;
    let request = Uuid::now_v7();
    let rid = request.to_string();
    let subject = Uuid::now_v7().to_string();
    let person = ["--person", subject.as_str()];
    let in_project = [&person[..], &["--project", "sample"]].concat();

    site.navigator(&add(&person))
        .await
        .refused(1, "pass --project or run from a Project checkout");
    let firm = [
        "--firm",
        subject.as_str(),
        "--person",
        subject.as_str(),
        "--project",
        "sample",
    ];
    site.navigator(&add(&firm))
        .await
        .refused(2, "unexpected argument '--firm'");
    site.navigator(&add(&in_project))
        .await
        .refused(1, "site refused the observation (HTTP 404 Not Found)");

    let log = "/app/api/graph/relationship-log";
    site.answer("POST", log, 201, json!({ "id": request }))
        .await;
    let recorded = format!("Recorded Relationship Log {request}");
    let retried = [&in_project[..], &["--request-id", &rid]].concat();
    let ran = site.navigator(&add(&retried)).await;
    assert_eq!(ran.succeeded().trim(), recorded);
    let (_, _, body) = site.last_request().await;
    assert_eq!(
        body,
        Some(json!({
            "request_id": request, "scope": "project",
            "project_id": site.project, "subject": "person", "subject_id": subject,
            "action": "witness", "detail": "Observed the signing",
        }))
    );
}

#[tokio::test]
async fn relationship_add_accepts_a_person_email_without_a_directory_search() {
    let site = Site::start().await;
    let request = Uuid::now_v7();
    let request_id = request.to_string();
    let endpoint = "/app/api/graph/relationship-log";
    site.answer("POST", endpoint, 201, json!({ "id": request }))
        .await;
    let email = "observer@example.com";
    let args = add(&[
        "--person-email",
        email,
        "--project",
        "sample",
        "--request-id",
        &request_id,
    ]);
    let result = site.navigator(&args).await;
    assert_eq!(
        result.succeeded().trim(),
        format!("Recorded Relationship Log {request}")
    );
    let (_, _, body) = site.last_request().await;
    assert_eq!(
        body,
        Some(json!({
            "request_id": request, "scope": "project", "project_id": site.project,
            "subject": "person", "person_email": email, "action": "witness",
            "detail": "Observed the signing",
        }))
    );

    site.navigator(&add(&["--person-email", email, "--person", &request_id]))
        .await
        .refused(2, "cannot be used with");
}
