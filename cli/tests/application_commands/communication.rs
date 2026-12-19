//! Communication commands against synthetic deployment and mounted Portal fixtures.
use serde_json::{json, Value};
use uuid::Uuid;

use crate::live::LiveSite;
use crate::site::Site;

#[tokio::test]
async fn communication_call_preview_posts_the_reviewed_recording_choice() {
    let site = Site::start().await;
    let door = site.door("communications/call-preview");
    let preview = json!({
        "bridge_to_lawyer": "+12025550124",
        "destination": "+12025550123",
        "record": true,
        "state": "preview",
    });
    site.answer("POST", &door, 200, preview.clone()).await;

    let run = site
        .navigator(&[
            "project",
            "communication",
            "call-preview",
            "--project",
            "sample",
            "--person-email",
            "recipient@example.test",
            "--record",
            "--confirm-consent",
        ])
        .await;
    assert_eq!(
        serde_json::from_str::<Value>(run.succeeded()).unwrap(),
        preview
    );
    assert_eq!(
        site.last_request().await,
        (
            "POST".to_owned(),
            door,
            Some(json!({
                "to": null,
                "person_email": "recipient@example.test",
                "record": true,
                "confirm_consent": true,
            }))
        )
    );
}

#[tokio::test]
async fn communication_mailing_proof_posts_the_filed_evidence_to_the_packet() {
    let site = Site::start().await;
    let packet = Uuid::now_v7().to_string();
    let receipt_message = Uuid::now_v7().to_string();
    let document = Uuid::now_v7().to_string();
    let door = site.door(&format!("communications/{packet}/mailing-proof"));
    let response = json!({"communication": Uuid::now_v7(), "check_task": Uuid::now_v7()});
    site.answer("POST", &door, 200, response.clone()).await;

    let run = site
        .navigator(&[
            "project",
            "communication",
            "mailing-proof",
            &packet,
            "--project",
            "sample",
            "--receipt-message",
            &receipt_message,
            "--document",
            &document,
            "--article-number",
            "70123456789012345678",
            "--mailed-on",
            "2026-12-03",
            "--check-on",
            "2026-12-10",
            "--kind",
            "mailing_receipt",
        ])
        .await;
    assert_eq!(
        serde_json::from_str::<Value>(run.succeeded()).unwrap(),
        response
    );
    assert_eq!(
        site.last_request().await,
        (
            "POST".to_owned(),
            door,
            Some(json!({
                "receipt_message": receipt_message,
                "document": document,
                "article_number": "70123456789012345678",
                "mailed_on": "2026-12-03",
                "check_on": "2026-12-10",
                "kind": "mailing_receipt",
            }))
        )
    );
}

#[tokio::test]
async fn communication_list_applies_the_project_filing_filters() {
    let site = Site::start().await;
    let door = site.door("communications");
    site.answer("GET", &door, 200, json!([])).await;

    let run = site
        .navigator(&[
            "project",
            "communication",
            "list",
            "--project",
            "sample",
            "--channel",
            "email_inbound",
            "--direction",
            "inbound",
            "--attachments",
            "--unfiled",
            "--role",
            "client",
        ])
        .await;
    assert_eq!(
        serde_json::from_str::<Value>(run.succeeded()).unwrap(),
        json!([])
    );
    let requests = site.server.received_requests().await.unwrap();
    let request = requests.last().unwrap();
    assert_eq!(request.url.path(), door);
    let pairs: std::collections::BTreeMap<_, _> = request.url.query_pairs().collect();
    assert_eq!(pairs.len(), 6);
    for (key, value) in [
        ("channel", "email_inbound"),
        ("direction", "inbound"),
        ("attachments", "true"),
        ("by_thread", "true"),
        ("unfiled", "true"),
        ("role", "client"),
    ] {
        assert_eq!(pairs.get(key).map(AsRef::as_ref), Some(value));
    }
}

#[tokio::test]
async fn communication_freshness_distinguishes_an_overdue_update_from_unavailable_evidence() {
    let summary = json!({
        "last_client_update_at": "2026-11-27T12:00:00Z",
        "days_since": 9,
        "window_days": 7,
        "stale": true,
    });
    for (status, refusal) in [
        (
            json!({"client_update": summary, "next_deadline": null}),
            None,
        ),
        (
            json!({}),
            Some("the deployment did not return client update freshness"),
        ),
        (
            json!({"client_update": {"error": "update evidence is unavailable"}}),
            Some("update evidence is unavailable"),
        ),
    ] {
        let site = Site::start().await;
        let door = site.door("status");
        site.answer("GET", &door, 200, status).await;

        let run = site
            .navigator(&[
                "project",
                "communication",
                "freshness",
                "--project",
                "sample",
            ])
            .await;
        if let Some(reason) = refusal {
            run.refused(1, reason);
        } else {
            assert_eq!(
                serde_json::from_str::<Value>(run.succeeded()).unwrap(),
                summary
            );
        }
        assert_eq!(site.last_request().await, ("GET".to_owned(), door, None));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn communication_create_warns_and_retire_and_correct_preserve_the_record() {
    store::test_support::with_postgres(async {
        let site = LiveSite::start(None, None, false).await;
        let body = site.root.path().join("mail.txt");
        std::fs::write(&body, "Synthetic filing receipt").unwrap();
        let log = |source: &str, counterparty: &str| {
            site.json(&[
                "communication",
                "create",
                "--channel",
                "email_outbound",
                "--direction",
                "outbound",
                "--at",
                "2026-12-03T11:22:33-08:00",
                "--source-ref",
                source,
                "--counterparty",
                counterparty,
                "--body-file",
                body.to_str().unwrap(),
            ])
        };

        let original = log("eml:original@example.test", "Example <client@example.test>");
        let duplicate = log(
            "gmail:lawyer@example.test:message-12",
            "client@example.test",
        );
        assert_eq!(duplicate["possible_duplicate_ids"][0], original["id"]);
        let id = duplicate["id"].as_str().unwrap();
        assert_ne!(id, original["id"].as_str().unwrap());

        let receipt = site.json(&["communication", "retire", id, "--reason", "Duplicate"]);
        assert_eq!(receipt["id"], id);
        assert_eq!(receipt["retired_by"], site.lawyer.to_string());
        assert_eq!(receipt["retirement_reason"], "Duplicate");
        let listed = site.json(&["communication", "list"]);
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["id"], original["id"]);

        let stored_body: String = sqlx::query_scalar("SELECT body FROM communication WHERE id=$1")
            .bind(Uuid::parse_str(id).unwrap())
            .fetch_one(site.pg.pool())
            .await
            .unwrap();
        assert_eq!(stored_body, "Synthetic filing receipt");

        let original_id = original["id"].as_str().unwrap();
        let correction = site.json(&[
            "communication",
            "correct",
            original_id,
            "--direction",
            "inbound",
            "--reason",
            "Received from the client",
        ]);
        assert_eq!(correction["actor_person_id"], site.lawyer.to_string());
        assert_eq!(correction["before_state"]["channel"], "email_outbound");
        assert_eq!(correction["after_state"]["direction"], "inbound");
        let listed = site.json(&["communication", "list"]);
        assert_eq!(listed[0]["channel"], "email_inbound");
        assert_eq!(listed[0]["direction"], "inbound");
    })
    .await;
}
