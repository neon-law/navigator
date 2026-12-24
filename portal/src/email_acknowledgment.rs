//! Save public support intake before sending one branded acknowledgment.
//! The shared Firm inbox owns storage; the email service owns transport.

use crate::inbound_email::InboundEmail;
use crate::inbox::{extract_addr, ingest_support_email};

const MAILBOXES: [&str; 2] = ["support@neonlaw.com", "staging@neonlaw.com"];

const ACKNOWLEDGMENT: &str = "We received your message and will respond soon.";

/// Prefer the actual receiving mailbox over display headers. Forwarded parsed
/// mail can retain its public recipient only in the original To header.
pub(crate) fn mailbox(email: &InboundEmail) -> Option<&'static str> {
    email
        .envelope
        .as_ref()
        .and_then(|envelope| {
            MAILBOXES.into_iter().find(|mailbox| {
                envelope
                    .to
                    .iter()
                    .any(|to| to.trim().eq_ignore_ascii_case(mailbox))
            })
        })
        .or_else(|| {
            MAILBOXES
                .into_iter()
                .find(|mailbox| extract_addr(&email.to).eq_ignore_ascii_case(mailbox))
        })
}

fn receipt_allowed(email: &InboundEmail) -> bool {
    let from = extract_addr(&email.from).to_lowercase();
    if !from.contains('@')
        || from.contains(['\r', '\n'])
        || MAILBOXES.contains(&from.as_str())
        || email.envelope.as_ref().is_some_and(|envelope| {
            envelope
                .from
                .as_ref()
                .is_some_and(|from| from.trim().is_empty() || from.trim() == "<>")
        })
    {
        return false;
    }
    let headers = if email.raw.is_empty() {
        email.headers.as_bytes()
    } else {
        &email.raw
    };
    if let Some(message) = mail_parser::MessageParser::default().parse(headers) {
        let headers = message.headers();
        let header = |name| headers.value(name).and_then(|value| value.as_text());
        if header("Auto-Submitted").is_some_and(|value| !value.trim().eq_ignore_ascii_case("no"))
            || header("Precedence").is_some_and(|value| {
                ["bulk", "list", "junk"].contains(&value.trim().to_lowercase().as_str())
            })
            || headers.contains("List-Id")
            || headers.value("Return-Path").is_some_and(|value| {
                matches!(value, mail_parser::HeaderValue::Empty)
                    || value.as_text().is_some_and(|value| value.trim() == "<>")
            })
        {
            return false;
        }
    }
    true
}

/// Save support intake before acknowledging it, including the summary lane.
/// Reservation is at most once: uncertain sends remain visible in the inbox.
/// Plan-provider mail follows the lawyer's review path, without an automatic receipt.
pub(crate) async fn receive(
    db: &store::application_store::ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    service: &dyn crate::email::EmailService,
    email: &InboundEmail,
) -> Result<(), String> {
    let Some(inbound) = ingest_support_email(db, storage, email).await? else {
        return Ok(());
    };
    let plan_mail = match crate::plan_assignment_lane::run(storage, email).await? {
        crate::plan_assignment_lane::LaneOutcome::NotPlanMail => false,
        outcome => {
            let staged =
                crate::plan_assignment_lane::stage_for_review(db, email, &inbound, &outcome).await;
            tracing::info!(
                message_id = %inbound.message_id,
                staged = staged.is_some(),
                parsed = matches!(outcome, crate::plan_assignment_lane::LaneOutcome::Parsed { .. }),
                "plan-assignment lane recorded the intake"
            );
            true
        }
    };
    crate::inbox::start_inbound_message_alert(inbound.message_id).await?;
    crate::inbox::start_inbound_message_triage(inbound.message_id).await?;
    if plan_mail {
        return Ok(());
    }
    let Some(mailbox) = mailbox(email).filter(|_| receipt_allowed(email)) else {
        return Ok(());
    };
    acknowledge(db, service, email, mailbox, &inbound).await
}

async fn acknowledge(
    db: &store::application_store::ApplicationStore,
    service: &dyn crate::email::EmailService,
    email: &InboundEmail,
    mailbox: &str,
    inbound: &store::inbox::IngestedInbound,
) -> Result<(), String> {
    let Some(id) = store::inbox::reserve_acknowledgment(db, inbound, ACKNOWLEDGMENT)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    let html = views::brand::scope(&views::brand::DEFAULT_BRANDING, async {
        workflows::email::render_email_html(ACKNOWLEDGMENT, &workflows::email::base_url_from_env())
    })
    .await;
    let mut outbound = crate::email::OutboundEmail::new(
        extract_addr(&email.from),
        "We received your message",
        ACKNOWLEDGMENT,
    )
    .with_from(mailbox)
    .with_reply_to(mailbox)
    .with_template("message-received")
    .with_html(html);
    outbound.auto_submitted = true;
    if let Some(message_id) = email.message_id.as_deref() {
        outbound = outbound.with_thread_refs(&[message_id.to_string()]);
    }
    if let Ok(receipt) = service.send(outbound).await {
        store::inbox::acknowledgment_submitted(db, id, receipt.message_id)
            .await
            .map_err(|error| error.to_string())
    } else {
        // The provider may have accepted a timed-out request. Preserve the
        // reservation and let intake succeed without another external send.
        tracing::warn!(message_id = %id, "support acknowledgment outcome unknown");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_email() -> InboundEmail {
        InboundEmail {
            from: "Sender <sender@example.com>".into(),
            to: "support@example.com".into(),
            subject: "Question".into(),
            text: "Hello".into(),
            ..InboundEmail::default()
        }
    }

    #[test]
    fn receipt_targets_only_the_two_public_mailboxes() {
        let mut email = sample_email();
        assert!(mailbox(&email).is_none());
        email.to = "Neon Law <STAGING@neonlaw.com>".into();
        assert_eq!(mailbox(&email), Some("staging@neonlaw.com"));
        email.to = "other@example.com".into();
        email.envelope = Some(crate::inbound_email::SmtpEnvelope {
            to: vec!["support@neonlaw.com".into()],
            from: None,
        });
        assert_eq!(mailbox(&email), Some("support@neonlaw.com"));
    }

    #[test]
    fn smtp_mailbox_takes_precedence_over_the_display_recipient() {
        let mut email = sample_email();
        email.to = "support@neonlaw.com".into();
        email.envelope = Some(crate::inbound_email::SmtpEnvelope {
            to: vec!["staging@neonlaw.com".into()],
            from: None,
        });
        assert_eq!(mailbox(&email), Some("staging@neonlaw.com"));
    }

    #[test]
    fn automatic_and_bulk_mail_never_receive_a_receipt() {
        let mut email = sample_email();
        assert!(receipt_allowed(&email));
        for header in [
            "Auto-Submitted: auto-replied",
            "Auto-Submitted: auto-generated",
            "Precedence: bulk",
            "List-Id: <list.example.com>",
            "Return-Path: <>",
        ] {
            email.raw = format!("From: sender@example.com\r\n{header}\r\n\r\nHello").into_bytes();
            assert!(!receipt_allowed(&email), "{header}");
        }
        email.raw =
            b"Auto-Submitted: no\r\nReturn-Path: <sender@example.com>\r\n\r\nHello".to_vec();
        assert!(receipt_allowed(&email));
        email.raw.clear();
        email.headers = "Auto-Submitted: auto-replied\r\n\r\n".into();
        assert!(!receipt_allowed(&email));
        email.headers.clear();
        email.from = "support@neonlaw.com".into();
        assert!(!receipt_allowed(&email));
        email.from = "sender@example.com".into();
        email.envelope = Some(crate::inbound_email::SmtpEnvelope {
            to: vec![],
            from: Some(String::new()),
        });
        assert!(!receipt_allowed(&email));
    }

    #[tokio::test]
    async fn plan_assignment_mail_stages_once_and_never_takes_a_generic_receipt() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.from = "ARAG <assignments@notice.arag.com>".into();
            email.to = "staging@neonlaw.com".into();
            email.subject = store::plan_assignment::fixtures::ARAG_SUBJECT.into();
            email.text = store::plan_assignment::fixtures::arag_case_request_text();
            email.message_id = Some("<plan-notice-1@notice.arag.com>".into());
            let logs = crate::test_tracing::capture_text();
            receive(&db, &storage, &service, &email).await.unwrap();
            let logged = logs.text();
            drop(logs);
            assert!(logged.contains("staged=true parsed=true"), "{logged}");
            assert!(service.captured().is_empty());
            // A redelivery stages the same record once, not twice.
            receive(&db, &storage, &service, &email).await.unwrap();
            assert!(service.captured().is_empty());
            let firm_id = store::firms::firm_id_for_brand_key(&db, "neon")
                .await
                .unwrap()
                .unwrap();
            let queue = store::plan_intake::list_by_firm(&db, firm_id)
                .await
                .unwrap();
            assert_eq!(queue.len(), 1);
            assert_eq!(
                queue[0].source_message_id,
                inbound_message_id(&db, &email).await,
                "the staged record anchors the ingested message"
            );
        })
        .await;
    }

    async fn inbound_message_id(
        db: &store::application_store::ApplicationStore,
        email: &InboundEmail,
    ) -> uuid::Uuid {
        let storage = crate::test_support::fs_storage().await;
        let inbound = ingest_support_email(db, &storage, email)
            .await
            .unwrap()
            .unwrap();
        inbound.message_id
    }

    #[tokio::test]
    async fn unparseable_plan_mail_skips_the_generic_receipt_and_stays_in_triage() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.from = "mail@legalshield.com".into();
            email.to = "staging@neonlaw.com".into();
            email.text = "please call us".into();
            receive(&db, &storage, &service, &email).await.unwrap();
            assert!(service.captured().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn support_email_is_saved_before_one_branded_receipt_across_retries() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.to = "staging@neonlaw.com".into();
            email.message_id = Some("fixture-message@example.com".into());
            receive(&db, &storage, &service, &email).await.unwrap();
            receive(&db, &storage, &service, &email).await.unwrap();
            let inbound = ingest_support_email(&db, &storage, &email)
                .await
                .unwrap()
                .unwrap();
            let saved = store::inbox::message_by_id(&db, inbound.message_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.body, "Hello");
            assert!(inbound.deduped);
            let sent = service.captured();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].to, "sender@example.com");
            assert_eq!(sent[0].from.as_deref(), Some("staging@neonlaw.com"));
            assert_eq!(sent[0].body, ACKNOWLEDGMENT);
            assert!(sent[0].auto_submitted);
            assert!(sent[0].html_body.as_ref().unwrap().contains("<img"));
            assert_eq!(
                sent[0].in_reply_to.as_deref(),
                Some("<fixture-message@example.com>")
            );
            let receipt = store::inbox::acknowledgment_for(&db, inbound.message_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(receipt.delivery_state, store::inbox::delivery::SUBMITTED);
        })
        .await;
    }

    #[tokio::test]
    async fn suppressed_automatic_mail_is_still_saved() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.to = "support@neonlaw.com".into();
            email.raw = b"Auto-Submitted: auto-replied\r\n\r\nHello".to_vec();
            receive(&db, &storage, &service, &email).await.unwrap();
            assert!(service.captured().is_empty());
            assert!(
                ingest_support_email(&db, &storage, &email)
                    .await
                    .unwrap()
                    .unwrap()
                    .deduped
            );
        })
        .await;
    }

    #[tokio::test]
    async fn public_support_mail_from_a_lawyer_is_saved_and_acknowledged() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Fixture Lawyer",
                    "sender@example.com",
                    store::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.to = "support@neonlaw.com".into();
            receive(&db, &storage, &service, &email).await.unwrap();
            assert_eq!(service.captured().len(), 1);
            assert!(
                ingest_support_email(&db, &storage, &email)
                    .await
                    .unwrap()
                    .unwrap()
                    .deduped
            );
        })
        .await;
    }

    #[tokio::test]
    async fn concurrent_receipts_reserve_one_send() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.to = "support@neonlaw.com".into();
            let inbound = ingest_support_email(&db, &storage, &email)
                .await
                .unwrap()
                .unwrap();
            let (first, second) = tokio::join!(
                acknowledge(&db, &service, &email, "support@neonlaw.com", &inbound),
                acknowledge(&db, &service, &email, "support@neonlaw.com", &inbound),
            );
            first.unwrap();
            second.unwrap();
            assert_eq!(service.captured().len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn messages_without_ids_dedupe_by_content_instead_of_subject() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.to = "support@neonlaw.com".into();
            receive(&db, &storage, &service, &email).await.unwrap();
            receive(&db, &storage, &service, &email).await.unwrap();
            email.text = "A different message".into();
            receive(&db, &storage, &service, &email).await.unwrap();
            assert_eq!(service.captured().len(), 2);
        })
        .await;
    }

    #[tokio::test]
    async fn messages_without_ids_keep_distinct_attachments() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.to = "support@neonlaw.com".into();
            email
                .attachments
                .push(crate::inbound_email::InboundAttachment {
                    filename: "fixture.txt".into(),
                    content_type: "text/plain".into(),
                    bytes: b"First".to_vec(),
                });
            receive(&db, &storage, &service, &email).await.unwrap();
            email.attachments[0].bytes = b"Second".to_vec();
            receive(&db, &storage, &service, &email).await.unwrap();
            assert_eq!(service.captured().len(), 2);
        })
        .await;
    }

    struct UncertainEmail(std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl crate::email::EmailService for UncertainEmail {
        async fn send(
            &self,
            _: crate::email::OutboundEmail,
        ) -> Result<crate::email::SendReceipt, crate::email::EmailError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(crate::email::EmailError::Transport("timeout".into()))
        }
    }

    #[tokio::test]
    async fn uncertain_send_is_saved_and_never_resent() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "neon").await;
            let service = UncertainEmail(std::sync::atomic::AtomicUsize::new(0));
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.to = "support@neonlaw.com".into();
            receive(&db, &storage, &service, &email).await.unwrap();
            receive(&db, &storage, &service, &email).await.unwrap();
            assert_eq!(service.0.load(std::sync::atomic::Ordering::SeqCst), 1);
            let inbound = ingest_support_email(&db, &storage, &email)
                .await
                .unwrap()
                .unwrap();
            let receipt = store::inbox::acknowledgment_for(&db, inbound.message_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(receipt.delivery_state, store::inbox::delivery::UNKNOWN);
        })
        .await;
    }

    #[tokio::test]
    async fn missing_firm_never_sends_a_receipt() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.to = "support@neonlaw.com".into();
            assert!(receive(&db, &storage, &service, &email).await.is_err());
            assert!(service.captured().is_empty());
        })
        .await;
    }

    /// Mail to another address is not support intake, and a receipt the store
    /// cannot reserve is never sent.
    #[tokio::test]
    async fn only_support_mail_with_a_reserved_receipt_is_acknowledged() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let brand = views::brand::BrandKey::Neon.as_str();
            store::test_support::seed_firm_with_new_brand(&db, brand).await;
            let service = crate::email::CapturingEmail::new();
            let storage = crate::test_support::fs_storage().await;
            let mut email = sample_email();
            email.to = "other@example.com".into();
            receive(&db, &storage, &service, &email).await.unwrap();
            let messages = async || {
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM message")
                    .fetch_one(pg.pool())
                    .await
                    .unwrap()
            };
            assert_eq!(messages().await, 0);

            email.to = "staging@neonlaw.com".into();
            email.message_id = Some("synthetic-receipt@example.com".into());
            let inbound = ingest_support_email(&db, &storage, &email)
                .await
                .unwrap()
                .unwrap();
            store::test_support::hide_table(&pg, "message").await;
            let refused = acknowledge(&db, &service, &email, "staging@neonlaw.com", &inbound).await;
            store::test_support::restore_table(&pg, "message").await;
            assert!(refused.is_err());
            assert!(service.captured().is_empty());

            // No failed statement passes for an acknowledged message.
            let attempts = std::sync::atomic::AtomicUsize::new(0);
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let attempt = attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let mut email = email.clone();
                email.message_id = Some(format!("synthetic-attempt-{attempt}@example.com"));
                let (storage, service) = (storage.clone(), service.clone());
                Box::pin(async move { receive(&db, &storage, &service, &email).await.is_err() })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
        })
        .await;
    }
}
