use super::*;
use serde_json::json;
use uuid::Uuid;
use wiremock::{
    matchers::{header, headers, method, path, query_param},
    Mock, MockServer, ResponseTemplate,
};

fn binding(firm: u128, mail: &str) -> Binding {
    let site = super::super::provider_settings::SiteMail {
        firm_id: Uuid::from_u128(firm),
        mail: model::mail_provider::MailProvider::Outlook {
            tenant_id: Uuid::from_u128(2),
            client_id: Uuid::from_u128(3),
        },
        mailbox: Some(mail.into()),
    };
    Binding::from_site(Some(&site)).unwrap().unwrap()
}

fn client(mock: &MockServer) -> Client {
    Client {
        http: outlook_auth::http_client().unwrap(),
        base: Url::parse(&format!("{}/v1.0", mock.uri())).unwrap(),
        access: "synthetic-access".into(),
        binding: binding(1, "owner@example.test"),
    }
}

const MIME: &[u8] = b"From: Sender <sender@example.test>\r\nTo: owner@example.test\r\nSubject: Example\r\nDate: Thu, 09 Oct 2025 00:03:00 +0100\r\nMessage-ID: <synthetic@example.test>\r\n\r\nExample body\r\n";

fn record(id: &str) -> serde_json::Value {
    json!({
        "id":id, "conversationId":"synthetic-conversation",
        "receivedDateTime":"2026-12-05T00:01:00Z", "subject":"Example",
        "hasAttachments":false, "isDraft":false,
        "from":{"emailAddress":{"address":"sender@example.test"}},
        "toRecipients":[{"emailAddress":{"address":"owner@example.test"}}]
    })
}

#[test]
fn outlook_links_resolve_only_on_microsoft_mail_hosts() {
    for link in [
        "AAMk-_1==",
        "https://outlook.office.com/mail/inbox/id/AAMk-_1%3D%3D",
        "https://outlook.office365.com/mail/deeplink/read/AAMk-_1%3D%3D?view=web",
        "https://outlook.office365.com/owa/?ItemID=AAMk-_1%3D%3D&viewmodel=ReadMessageItem",
    ] {
        assert_eq!(message_id(link).unwrap(), "AAMk-_1==");
    }
    let mut userinfo = Url::parse("https://outlook.office.com/mail/inbox/id/AAMk").unwrap();
    userinfo.set_username("synthetic").unwrap();
    assert!(message_id(userinfo.as_str()).is_err());
    for link in [
        "https://outlook.office.com.evil.example/mail/inbox/id/AAMk",
        "https://outlook.office.com:12345/mail/inbox/id/AAMk",
        "https://outlook.office.com/mail/inbox/id/%2E%2E",
        "https://outlook.office.com/mail/inbox",
        "https://outlook.office.com/owa/?ItemID=AAMk&ItemID=other",
    ] {
        assert!(message_id(link).is_err(), "{link}");
    }
}

#[test]
fn graph_body_text_handles_html_messages() {
    let body: Body = serde_json::from_value(json!({
        "contentType":"html", "content":"<p>Example <strong>reply</strong>.</p>"
    }))
    .unwrap();
    assert_eq!(body.text().trim(), "Example reply.");
}

#[tokio::test]
async fn outlook_archive_moves_the_immutable_message_into_archive_once() {
    let server = MockServer::start().await;
    let client = client(&server);
    Mock::given(method("GET"))
        .and(path("/v1.0/me/mailFolders/archive"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"archive-folder"})))
        .expect(2)
        .mount(&server)
        .await;
    let mut inbox = record("message-one");
    inbox["parentFolderId"] = json!("inbox-folder");
    inbox["internetMessageId"] = json!("<synthetic@example.test>");
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one"))
        .respond_with(ResponseTemplate::new(200).set_body_json(inbox))
        .expect(1)
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let mut archived = record("message-one");
    archived["parentFolderId"] = json!("archive-folder");
    archived["internetMessageId"] = json!("<synthetic@example.test>");
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&archived))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages/message-one/move"))
        .and(header("Prefer", IMMUTABLE))
        .and(wiremock::matchers::body_json(
            json!({"destinationId":"archive"}),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(&archived))
        .expect(1)
        .mount(&server)
        .await;
    client
        .archive_message("message-one", "synthetic@example.test")
        .await
        .unwrap();
    client
        .archive_message("message-one", "synthetic@example.test")
        .await
        .unwrap();
    server.verify().await;
    assert_eq!(server.received_requests().await.unwrap().len(), 5);
}

#[tokio::test]
async fn graph_returns_exact_conversation_and_mime_with_immutable_ids() {
    let server = MockServer::start().await;
    let client = client(&server);
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one"))
        .respond_with(ResponseTemplate::new(200).set_body_json(record("message-one")))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .and(query_param(
            "$filter",
            "conversationId eq 'synthetic-conversation'",
        ))
        .and(header("Authorization", "Bearer synthetic-access"))
        .and(headers(
            "Prefer",
            vec![IMMUTABLE, "outlook.body-content-type=\"text\""],
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"value":[record("message-one")]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(MIME))
        .expect(1)
        .mount(&server)
        .await;
    let messages = client.conversation("message-one").await.unwrap();
    let filed = prepared_message(&client, &messages[0]).await.unwrap();
    assert_eq!(&filed.raw, MIME);
    assert_eq!(
        filed.parsed.source_ref,
        source_ref(&client.binding, "message-one")
    );
}

#[tokio::test]
async fn graph_sends_native_search_unchanged_and_rejects_cross_origin_pages() {
    let server = MockServer::start().await;
    let other = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .and(query_param(
            "$search",
            "\"from:sender@example.test AND subject:Example\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value":[record("message-one")],
            "@odata.nextLink":format!("{}/v1.0/me/messages?$skip=1", other.uri())
        })))
        .expect(2)
        .mount(&server)
        .await;
    let client = client(&server);
    let query = "from:sender@example.test AND subject:Example";
    assert_eq!(
        client.search(query, false).await.unwrap()[0].id,
        "message-one"
    );
    assert!(client
        .search(query, true)
        .await
        .unwrap_err()
        .to_string()
        .contains("invalid mailbox page"));
    assert!(other.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn file_and_parse_reuse_the_project_scoped_outlook_communication() {
    let server = MockServer::start().await;
    let client = client(&server);
    let project_id = Uuid::from_u128(4);
    let asset = Uuid::from_u128(5);
    let communication = Uuid::from_u128(6);
    let documents = format!("/app/api/projects/{project_id}/documents");
    let filing_door = format!("/app/api/projects/{project_id}/mail/eml");
    let version = json!({
        "asset_id":asset, "version":1, "created_at":"2026-12-05T00:00:00Z",
        "sha256":model::documents::sha256_hex(MIME),"size_bytes":MIME.len()
    });
    let mut revision = version.clone();
    revision["filename"] = json!("2025.10.09_Example.eml");
    revision["operative"] = json!(true);
    Mock::given(method("GET"))
        .and(path(format!("{documents}/revisions")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"kind":"letter","revisions":[revision]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(&documents))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(&documents))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "kind":"letter","visibility":"internal","current_version":version
        })))
        .mount(&server)
        .await;
    let reference = source_ref(&client.binding, "message-one");
    assert_ne!(
        reference,
        source_ref(&binding(1, "other@example.test"), "message-one")
    );
    assert_ne!(
        reference,
        source_ref(&binding(9, "owner@example.test"), "message-one")
    );
    let replay = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("POST"))
        .and(path(filing_door))
        .and(wiremock::matchers::body_partial_json(json!({
            "source_ref":reference, "source_document":asset, "mailbox":"owner@example.test"
        })))
        .respond_with(move |_: &wiremock::Request| {
            let dup = replay.fetch_add(1, std::sync::atomic::Ordering::Relaxed) > 0;
            ResponseTemplate::new(if dup { 200 } else { 201 }).set_body_json(json!({
                "deduped":dup, "communication_id":communication,
            }))
        })
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(MIME))
        .expect(2)
        .mount(&server)
        .await;
    let project = super::super::FilingProject {
        local: None,
        code: "example".into(),
        base: server.uri(),
        token: "synthetic-navigator".into(),
        id: project_id,
    };
    let doc = document_client(&project).unwrap();
    for _ in 0..2 {
        let message: Message = serde_json::from_value(record("message-one")).unwrap();
        let item = prepared_message(&client, &message).await.unwrap();
        file_message(
            &client,
            &project,
            &doc,
            &item,
            None,
            super::super::receipt_body::Request::Skip,
            false,
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn outlook_reply_creates_one_unsent_draft_and_checks_the_readback() {
    let graph = MockServer::start().await;
    let client = client(&graph);
    let mut source = record("source-message");
    source["replyTo"] = json!([{"emailAddress":{"address":"reply-to@example.test"}}]);
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/source-message"))
        .respond_with(ResponseTemplate::new(200).set_body_json(source))
        .expect(1)
        .mount(&graph)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages/source-message/createReply"))
        .and(header("Authorization", "Bearer synthetic-access"))
        .and(header("Prefer", IMMUTABLE))
        .and(wiremock::matchers::body_json(json!({
            "message":{"body":{"contentType":"Text","content":"Synthetic reply"}}
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"reply-draft"})))
        .expect(1)
        .mount(&graph)
        .await;
    let mut draft = record("reply-draft");
    draft["isDraft"] = json!(true);
    draft["toRecipients"] = json!([{"emailAddress":{"address":"reply-to@example.test"}}]);
    draft["body"] = json!({"contentType":"text","content":"Synthetic reply\r\n\r\nQuoted message"});
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/reply-draft"))
        .respond_with(ResponseTemplate::new(200).set_body_json(draft))
        .expect(1)
        .mount(&graph)
        .await;
    let result = client
        .reply("source-message", "Synthetic reply")
        .await
        .unwrap();
    let headers = result.headers(&client.binding.mailbox);
    assert!(headers.is_draft);
    assert_eq!(headers.to, vec!["reply-to@example.test"]);
    assert_eq!(headers.message_id, "reply-draft");
    let requests = graph.received_requests().await.unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .count(),
        1
    );
}

#[tokio::test]
async fn outlook_reply_refuses_a_readback_that_is_already_sent() {
    let graph = MockServer::start().await;
    let client = client(&graph);
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/source-message"))
        .respond_with(ResponseTemplate::new(200).set_body_json(record("source-message")))
        .expect(1)
        .mount(&graph)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages/source-message/createReply"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"reply-draft"})))
        .expect(1)
        .mount(&graph)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/reply-draft"))
        .respond_with(ResponseTemplate::new(200).set_body_json(record("reply-draft")))
        .expect(1)
        .mount(&graph)
        .await;
    let error = client
        .reply("source-message", "Synthetic reply")
        .await
        .err()
        .unwrap();
    assert!(
        format!("{error:#}").contains("the returned message did not match the new unsent reply")
    );
}

#[tokio::test]
async fn outlook_draft_edit_requires_fresh_readback_and_preserves_quoted_history() {
    let graph = MockServer::start().await;
    let client = client(&graph);
    let mut draft = record("existing-draft");
    draft["isDraft"] = json!(true);
    draft["body"] = json!({"contentType":"text","content":"Old reply\r\n\r\nQuoted text"});
    draft["uniqueBody"] = json!({"contentType":"text","content":"Old reply"});
    let route = "/v1.0/me/messages/existing-draft";
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(draft.clone()))
        .expect(2)
        .mount(&graph)
        .await;
    Mock::given(method("PATCH"))
        .and(path(route))
        .and(wiremock::matchers::body_json(json!({
            "body":{"contentType":"Text","content":"Revised reply\n\nQuoted text"}
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(draft))
        .expect(1)
        .mount(&graph)
        .await;
    let changes =
        drafts::DraftChanges::prepare(Some("Revised reply".into()), None, &[], &[], &[], &[])
            .unwrap();
    let error = client
        .update_draft("existing-draft", changes)
        .await
        .err()
        .unwrap();
    let message = format!("{error:#}");
    assert!(message.contains("existing-draft"));
    assert!(message.contains("body differs"));
}

#[tokio::test]
async fn outlook_new_draft_verifies_attachment_bytes_without_a_send_call() {
    let graph = MockServer::start().await;
    let client = client(&graph);
    let fixture = tempfile::tempdir().unwrap();
    let attachment = fixture.path().join("example.txt");
    std::fs::write(&attachment, b"synthetic").unwrap();
    let fields = json!({
        "body":{"contentType":"Text","content":"Synthetic draft\n\n-- \nExample Attorney"},
        "subject":"Example", "toRecipients":[{"emailAddress":{"address":"sender@example.test"}}]
    });
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages"))
        .and(wiremock::matchers::body_json(fields))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"draft"})))
        .expect(1)
        .mount(&graph)
        .await;
    let mut draft = record("draft");
    draft["isDraft"] = json!(true);
    draft["body"] =
        json!({"contentType":"text","content":"Synthetic draft\r\n\r\n-- \r\nExample Attorney"});
    draft["toRecipients"] = json!([{"emailAddress":{"address":"sender@example.test"}}]);
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/draft"))
        .respond_with(ResponseTemplate::new(200).set_body_json(draft))
        .expect(2)
        .mount(&graph)
        .await;
    let route = "/v1.0/me/messages/draft/attachments";
    let inline = json!({"id":"inline-image", "name":"signature.png", "isInline":true});
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[inline]})))
        .up_to_n_times(1)
        .expect(1)
        .mount(&graph)
        .await;
    let file = json!({
        "id":"attachment-id", "name":"example.txt", "contentType":"text/plain",
        "contentBytes":"c3ludGhldGlj"
    });
    Mock::given(method("POST"))
        .and(path(route))
        .and(wiremock::matchers::body_partial_json(json!({
            "name":"example.txt", "contentBytes":"c3ludGhldGlj"
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(&file))
        .expect(1)
        .mount(&graph)
        .await;
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[file, inline]})))
        .expect(1)
        .mount(&graph)
        .await;
    let changes = drafts::DraftChanges::prepare(
        Some("Synthetic draft\n\n-- \nExample Attorney".into()),
        Some("Example"),
        &["sender@example.test".into()],
        &[],
        &[],
        std::slice::from_ref(&attachment),
    )
    .unwrap();
    assert!(client.create_draft(changes).await.unwrap().is_draft);
    assert_eq!(graph.received_requests().await.unwrap().len(), 6);

    std::fs::File::options()
        .write(true)
        .open(&attachment)
        .unwrap()
        .set_len(3_000_000)
        .unwrap();
    assert!(drafts::DraftChanges::prepare(None, None, &[], &[], &[], &[attachment]).is_err());
}

#[tokio::test]
async fn header_search_returns_only_addresses_from_matched_message_headers() {
    let graph = MockServer::start().await;
    let client = client(&graph);
    let mut message = record("source-message");
    message["ccRecipients"] = json!([{"emailAddress":{"address":"colleague@example.test"}}]);
    message["body"] = json!({"content":"mailto:unverified@example.test"});
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .and(query_param("$search", "\"colleague\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[message]})))
        .expect(1)
        .mount(&graph)
        .await;
    let found = client.search_messages("colleague", false).await.unwrap();
    let headers = serde_json::to_value(found[0].headers(&client.binding.mailbox)).unwrap();
    assert_eq!(headers["mailbox"], "owner@example.test");
    assert_eq!(headers["message_id"], "source-message");
    assert_eq!(headers["cc"], json!(["colleague@example.test"]));
    assert!(!headers.to_string().contains("unverified@example.test"));
}
