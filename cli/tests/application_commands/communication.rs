//! Communication corrections through the CLI, mounted Portal and PostgreSQL.
use uuid::Uuid;

use crate::live::LiveSite;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn communication_create_warns_and_retire_preserves_the_duplicate_record() {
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
    })
    .await;
}
