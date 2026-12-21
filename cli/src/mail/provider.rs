//! The mailbox operations shared by the draft-only mail commands.

use anyhow::Result;

use super::{
    DraftMessage, DraftResponse, GmailClient, InboxPreviewThread, MailMessage, MailProfile,
    MailThread, ThreadSummary,
};

#[async_trait::async_trait]
pub(super) trait Provider: Sync {
    async fn search(&self, query: &str, all: bool) -> Result<Vec<ThreadSummary>>;
    async fn inbox_preview(&self, limit: usize) -> Result<Vec<InboxPreviewThread>>;
    async fn thread(&self, id: &str) -> Result<MailThread>;
    async fn message(&self, id: &str) -> Result<MailMessage>;
    async fn raw_message_bytes(&self, id: &str) -> Result<Vec<u8>>;
    async fn profile(&self) -> Result<MailProfile>;
    async fn save_draft(&self, draft: &DraftMessage) -> Result<DraftResponse>;
}

pub(super) async fn search(
    mailbox: &impl Provider,
    query: &str,
    all: bool,
) -> Result<Vec<ThreadSummary>> {
    mailbox.search(query, all).await
}

#[async_trait::async_trait]
impl Provider for GmailClient {
    async fn search(&self, query: &str, all: bool) -> Result<Vec<ThreadSummary>> {
        self.search(query, all).await
    }
    async fn inbox_preview(&self, limit: usize) -> Result<Vec<InboxPreviewThread>> {
        self.inbox_preview(limit).await
    }
    async fn thread(&self, id: &str) -> Result<MailThread> {
        self.thread(id).await
    }
    async fn message(&self, id: &str) -> Result<MailMessage> {
        self.message(id).await
    }
    async fn raw_message_bytes(&self, id: &str) -> Result<Vec<u8>> {
        self.raw_message_bytes(id).await
    }
    async fn profile(&self) -> Result<MailProfile> {
        self.profile().await
    }
    async fn save_draft(&self, draft: &DraftMessage) -> Result<DraftResponse> {
        self.save_draft(draft).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Stub;

    #[async_trait::async_trait]
    impl Provider for Stub {
        async fn search(&self, query: &str, all: bool) -> Result<Vec<ThreadSummary>> {
            assert_eq!(query, "subject:example");
            assert!(all);
            Ok(vec![ThreadSummary {
                id: "synthetic-thread".into(),
                snippet: None,
            }])
        }
        async fn inbox_preview(&self, _: usize) -> Result<Vec<InboxPreviewThread>> {
            unreachable!()
        }
        async fn thread(&self, _: &str) -> Result<MailThread> {
            unreachable!()
        }
        async fn message(&self, _: &str) -> Result<MailMessage> {
            unreachable!()
        }
        async fn raw_message_bytes(&self, _: &str) -> Result<Vec<u8>> {
            unreachable!()
        }
        async fn profile(&self) -> Result<MailProfile> {
            unreachable!()
        }
        async fn save_draft(&self, _: &DraftMessage) -> Result<DraftResponse> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn search_uses_the_provider_without_rewriting_its_query() {
        let result = search(&Stub, "subject:example", true).await.unwrap();
        assert_eq!(result[0].id, "synthetic-thread");
    }

    #[tokio::test]
    async fn the_gmail_client_answers_every_provider_operation_through_its_own_api() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/threads"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "threads": [{"id": "synthetic-thread"}],
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/profile"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "emailAddress": "lawyer@example.test",
            })))
            .mount(&server)
            .await;
        let gmail = GmailClient::with_base_url(
            "synthetic-token".into(),
            url::Url::parse(&server.uri()).unwrap(),
        );
        let found = search(&gmail, "subject:example", false).await.unwrap();
        assert_eq!(found[0].id, "synthetic-thread");
        assert_eq!(
            Provider::profile(&gmail).await.unwrap().email_address,
            "lawyer@example.test"
        );
        // Every other operation reaches Gmail and surfaces its refusal.
        assert!(Provider::inbox_preview(&gmail, 1).await.is_err());
        assert!(Provider::thread(&gmail, "synthetic-thread").await.is_err());
        assert!(Provider::message(&gmail, "synthetic-message")
            .await
            .is_err());
        assert!(Provider::raw_message_bytes(&gmail, "synthetic-message")
            .await
            .is_err());
        let draft = DraftMessage {
            id: None,
            thread_id: None,
            raw: String::new(),
        };
        assert!(Provider::save_draft(&gmail, &draft).await.is_err());
    }
}
