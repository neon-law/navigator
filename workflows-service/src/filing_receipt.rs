//! The receipt a lawyer gets by email once an approved Inbox filing lands.

use std::sync::Arc;

use anyhow::Context as _;
use store::application_store::ApplicationStore;
use store::inbox_triage::FilingApproval;
use uuid::Uuid;
use workflows::{EmailService, OutboundEmail};

/// The sender of filing receipts, such as `Example Bot <contact@example.com>`.
/// Unset, no receipt is sent. The mail provider must accept the address.
pub const FROM_ENV: &str = "NAVIGATOR_INBOX_RECEIPT_FROM";

/// Emails the approving lawyer where a filing landed. The receipt goes only to
/// that lawyer: the thread can include clients and opposing counsel.
#[derive(Clone)]
pub struct FilingReceipts {
    db: ApplicationStore,
    email: Arc<dyn EmailService>,
    from_name: Option<String>,
    from: String,
    origin: String,
}

impl FilingReceipts {
    /// `None` until `from` names a sender.
    ///
    /// # Errors
    ///
    /// Refuses a sender without an address, or one with no portal origin for
    /// its links.
    pub fn new(
        db: ApplicationStore,
        email: Arc<dyn EmailService>,
        from: Option<&str>,
        origin: Option<&str>,
    ) -> anyhow::Result<Option<Self>> {
        let Some(from) = from.map(str::trim).filter(|from| !from.is_empty()) else {
            return Ok(None);
        };
        let (name, address) = from
            .strip_suffix('>')
            .and_then(|from| from.split_once('<'))
            .map_or(("", from), |(name, address)| (name.trim(), address.trim()));
        anyhow::ensure!(
            address.contains('@') && !address.contains(char::is_whitespace),
            "{FROM_ENV} must name an email address"
        );
        let origin = origin
            .ok_or_else(|| anyhow::anyhow!("{FROM_ENV} requires NAVIGATOR_PUBLIC_HOST"))?
            .trim_end_matches('/');
        Ok(Some(Self {
            db,
            email,
            from_name: (!name.is_empty()).then(|| name.to_owned()),
            from: address.to_owned(),
            origin: origin.to_owned(),
        }))
    }

    /// Send one receipt for the filed message, or for its filed attachment
    /// `document`. The filing has already landed, so a failure is only logged.
    pub async fn send(&self, approval: &FilingApproval, document: Option<Uuid>) {
        let id = approval.message_id;
        let _ = self
            .try_send(approval, document)
            .await
            .inspect_err(|_| tracing::warn!(message_id = %id, "Inbox filing receipt was not sent"));
    }

    async fn try_send(
        &self,
        approval: &FilingApproval,
        document: Option<Uuid>,
    ) -> anyhow::Result<()> {
        let email = self.compose(approval, document).await?;
        self.email.send(email).await?;
        Ok(())
    }

    async fn compose(
        &self,
        approval: &FilingApproval,
        document: Option<Uuid>,
    ) -> anyhow::Result<OutboundEmail> {
        let person = store::persons::find_by_id(&self.db, approval.approved_by)
            .await?
            .context("the approving Person")?;
        let project = store::projects::find_by_id(&self.db, approval.project_id)
            .await?
            .context("the Project")?;
        let message = store::inbox::message_by_id(&self.db, approval.message_id)
            .await?
            .context("the Message")?;
        let conversation = store::inbox::conversation_by_id(&self.db, message.conversation_id)
            .await?
            .context("the Conversation")?;
        let base = format!("{}/app/projects/{}", self.origin, project.code);
        let (filed, label, link) = document.map_or_else(
            || {
                (
                    "This email is",
                    "Open the correspondence",
                    format!("{base}/communications"),
                )
            },
            |id| {
                (
                    "An attachment from this email is",
                    "Open the document",
                    format!("{base}/documents/{id}"),
                )
            },
        );
        let summary = format!("{filed} filed in {} as an internal record.", project.code);
        let mut email = OutboundEmail::new(
            person.email,
            reply_subject(conversation.subject.as_deref().unwrap_or_default()),
            format!("{summary}\n\n{label}: {link}"),
        )
        .with_from(self.from.clone())
        .with_template("inbox-filing-receipt")
        .with_person(person.id.to_string())
        .with_html(workflows::email::render_email_html(
            &format!("{summary}\n\n[{label}]({link})"),
            &self.origin,
        ))
        // Only an RFC 5322 id threads; other lanes store their own keys.
        .with_thread_refs(
            message
                .provider_message_id
                .filter(|id| id.contains('@'))
                .as_slice(),
        );
        email.from_name.clone_from(&self.from_name);
        email.auto_submitted = true;
        Ok(email)
    }
}

/// Mail clients thread on the subject as well as the message id.
fn reply_subject(subject: &str) -> String {
    let subject = subject.trim();
    match subject.get(..3) {
        Some(prefix) if prefix.eq_ignore_ascii_case("re:") => subject.to_owned(),
        _ => format!("Re: {subject}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receipt_needs_a_sender_address_and_a_portal_to_link() {
        let new = |from, origin| {
            FilingReceipts::new(
                ApplicationStore::uninitialized(),
                Arc::new(workflows::CapturingEmail::new()),
                from,
                origin,
            )
        };
        let origin = Some("https://portal.example.com/");
        assert!(new(None, None).unwrap().is_none());
        assert!(new(Some(" "), origin).unwrap().is_none());
        assert!(new(Some("Example Bot"), origin).is_err());
        assert!(new(Some("bot@example.com"), None).is_err());
        let plain = new(Some("bot@example.com"), origin).unwrap().unwrap();
        assert_eq!(
            (plain.from_name, plain.from.as_str()),
            (None, "bot@example.com")
        );
        let named = new(Some("Example Bot <bot@example.com>"), origin)
            .unwrap()
            .unwrap();
        assert_eq!(named.from_name.as_deref(), Some("Example Bot"));
        assert_eq!(named.from, "bot@example.com");
        assert_eq!(named.origin, "https://portal.example.com");
    }

    #[test]
    fn a_receipt_keeps_the_thread_subject() {
        assert_eq!(reply_subject(" RE: Notice "), "RE: Notice");
        assert_eq!(reply_subject("Notice"), "Re: Notice");
        assert_eq!(reply_subject(""), "Re: ");
    }

    #[tokio::test]
    async fn a_receipt_for_missing_records_only_logs_a_warning() {
        store::test_support::with_required_postgres(async {
            let email = workflows::CapturingEmail::new();
            let receipts = FilingReceipts::new(
                ApplicationStore::uninitialized(),
                Arc::new(email.clone()),
                Some("bot@example.com"),
                Some("https://portal.example.com"),
            )
            .unwrap()
            .unwrap();
            let approval = FilingApproval {
                triage_id: Uuid::now_v7(),
                message_id: Uuid::now_v7(),
                project_id: Uuid::now_v7(),
                approved_by: Uuid::now_v7(),
                review_revision: chrono::Utc::now(),
                assignment_id: None,
            };
            let logs = crate::test_logs::capture();
            receipts.send(&approval, None).await;
            assert!(email.captured().is_empty());
            assert!(logs.text().contains("Inbox filing receipt was not sent"));
            assert!(logs.text().contains(&approval.message_id.to_string()));
        })
        .await;
    }
}
