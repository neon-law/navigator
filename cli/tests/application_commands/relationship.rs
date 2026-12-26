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

#[tokio::test]
async fn relationship_edge_records_typed_edge_between_existing_ids() {
    let site = Site::start().await;
    let entity = Uuid::now_v7().to_string();
    let person = Uuid::now_v7().to_string();
    let firm = Uuid::now_v7().to_string();
    let edge_id = Uuid::now_v7();
    let endpoint = "/app/api/graph/relationships";
    let base = [
        "relationship",
        "edge",
        "--from-entity",
        &entity,
        "--to-person",
        &person,
    ];

    site.navigator(&[&base[..], &["--kind", "officer"]].concat())
        .await
        .refused(1, "unknown Relationship Edge kind");

    let project_args = [&base[..], &["--kind", "employs", "--project", "sample"]].concat();
    site.navigator(&project_args)
        .await
        .refused(1, "site refused the Relationship Edge (HTTP 404 Not Found)");

    site.answer(
        "POST",
        endpoint,
        201,
        json!({ "id": edge_id, "kind": "employs" }),
    )
    .await;
    let edge_id_str = edge_id.to_string();
    let detailed = [
        &project_args[..],
        &[
            "--detail",
            "Synthetic employment record",
            "--request-id",
            &edge_id_str,
        ],
    ]
    .concat();
    let ran = site.navigator(&detailed).await;
    assert_eq!(
        ran.succeeded().trim(),
        format!("Recorded Relationship Edge {edge_id} (employs)")
    );
    assert_eq!(
        site.last_request().await.2,
        Some(json!({
            "request_id": edge_id,
            "from": "entity", "from_id": entity, "to": "person", "to_id": person,
            "kind": "employs", "project_id": site.project, "detail": "Synthetic employment record",
        }))
    );

    let firm_req = Uuid::now_v7();
    let firm_req_str = firm_req.to_string();
    let ran = site
        .navigator(&[
            "relationship",
            "edge",
            "--from-person",
            &person,
            "--to-entity",
            &entity,
            "--kind",
            "of_counsel_to",
            "--firm",
            &firm,
            "--request-id",
            &firm_req_str,
        ])
        .await;
    assert_eq!(
        ran.succeeded().trim(),
        format!("Recorded Relationship Edge {edge_id} (employs)")
    );
    assert_eq!(
        site.last_request().await.2,
        Some(json!({
            "request_id": firm_req,
            "from": "person", "from_id": person, "to": "entity", "to_id": entity,
            "kind": "of_counsel_to", "firm_id": firm,
        }))
    );
}

#[tokio::test]
async fn relationship_role_records_person_entity_role_between_existing_ids() {
    let site = Site::start().await;
    let person = Uuid::now_v7().to_string();
    let entity = Uuid::now_v7().to_string();
    let firm = Uuid::now_v7().to_string();
    let endpoint = "/app/api/graph/entity-roles";

    // Unknown role is rejected before contacting the site.
    site.navigator(&[
        "relationship",
        "role",
        "--person",
        &person,
        "--entity",
        &entity,
        "--role",
        "employs",
    ])
    .await
    .refused(1, "unknown Person-Entity Role");

    // Server refusal surfaces the HTTP status.
    site.navigator(&[
        "relationship",
        "role",
        "--person",
        &person,
        "--entity",
        &entity,
        "--role",
        "officer",
        "--project",
        "sample",
    ])
    .await
    .refused(
        1,
        "site refused the Person-Entity Role (HTTP 404 Not Found)",
    );

    // Project-scoped Person-Entity Role write.
    site.answer(
        "POST",
        endpoint,
        201,
        json!({
            "person_id": person,
            "entity_id": entity,
            "role": "officer"
        }),
    )
    .await;
    let ran = site
        .navigator(&[
            "relationship",
            "role",
            "--person",
            &person,
            "--entity",
            &entity,
            "--role",
            "officer",
            "--project",
            "sample",
        ])
        .await;
    assert_eq!(
        ran.succeeded().trim(),
        format!("Recorded Person-Entity Role officer (person {person}, entity {entity})")
    );
    let (_, _, body) = site.last_request().await;
    assert_eq!(
        body,
        Some(json!({
            "person_id": person,
            "entity_id": entity,
            "role": "officer",
            "project_id": site.project,
        }))
    );

    // Firm-scoped Person-Entity Role write without --project.
    let ran = site
        .navigator(&[
            "relationship",
            "role",
            "--person",
            &person,
            "--entity",
            &entity,
            "--role",
            "manager",
            "--firm",
            &firm,
        ])
        .await;
    assert!(ran.succeeded().contains("Recorded Person-Entity Role"));
    let (_, _, body) = site.last_request().await;
    assert_eq!(
        body,
        Some(json!({
            "person_id": person,
            "entity_id": entity,
            "role": "manager",
            "firm_id": firm,
        }))
    );
}
