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
    async fn archive_message(&self, id: &str) -> Result<()>;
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
    async fn archive_message(&self, id: &str) -> Result<()> {
        self.archive_message(id).await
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
        async fn archive_message(&self, _: &str) -> Result<()> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn search_uses_the_provider_without_rewriting_its_query() {
        let result = search(&Stub, "subject:example", true).await.unwrap();
        assert_eq!(result[0].id, "synthetic-thread");
    }
}
