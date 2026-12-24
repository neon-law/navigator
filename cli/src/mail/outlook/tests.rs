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
    let http = outlook_auth::http_client().unwrap();
    let binding = binding(1, "owner@example.test");
    let mut client = Client::authorized(binding, http, Ok("synthetic-access".into())).unwrap();
    assert_eq!(client.base.as_str(), GRAPH_API);
    client.base = Url::parse(&format!("{}/v1.0", mock.uri())).unwrap();
    client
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
    // The Project's Firm names the mailbox a filed message is archived in.
    let site = MockServer::start().await;
    let project = Uuid::from_u128(4);
    serve(
        &site,
        "/app/api/mail-provider",
        json!({
            "firm_id":Uuid::from_u128(1), "mailbox":"owner@example.test", "project":project,
            "mail":{
                "provider":"outlook", "tenant_id":Uuid::from_u128(2), "client_id":Uuid::from_u128(3)
            }
        }),
    )
    .await;
    archive_through(
        |bound| async move {
            assert_eq!(bound.mailbox, "owner@example.test");
            Ok(client)
        },
        (&site.uri(), "synthetic-navigator", project),
        "message-one",
        "synthetic@example.test",
    )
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
        .respond_with(move |request: &wiremock::Request| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            assert!(body.get("gmail_sent").is_none());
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
    let doc = project.document_client().unwrap();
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

fn action(args: &[&str]) -> MailAction {
    #[derive(clap::Parser)]
    struct Mail {
        #[command(subcommand)]
        action: MailAction,
    }
    <Mail as clap::Parser>::parse_from(std::iter::once("mail").chain(args.iter().copied())).action
}

/// Run a parsed `navigator mail` command against the mock Graph server.
async fn dispatched(server: &MockServer, args: &[&str]) -> Result<()> {
    dispatched_for(server, args, None).await
}

/// Run a parsed `navigator mail` command for the Firm of `binding(1, …)`,
/// reading Graph from `server` and the Navigator site from `host`.
async fn dispatched_for(server: &MockServer, args: &[&str], host: Option<&str>) -> Result<()> {
    let base = Url::parse(&format!("{}/v1.0", server.uri())).unwrap();
    dispatch(
        action(args),
        binding(1, "owner@example.test"),
        host,
        move |binding| async move {
            Ok(Client {
                http: outlook_auth::http_client()?,
                base,
                access: "synthetic-access".into(),
                binding,
            })
        },
    )
    .await
}

async fn serve(server: &MockServer, route: &str, body: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn received(id: &str, conversation: &str, at: &str) -> serde_json::Value {
    let mut message = record(id);
    message["conversationId"] = json!(conversation);
    message["receivedDateTime"] = json!(at);
    message
}

#[tokio::test]
async fn inbox_preview_groups_received_conversations_oldest_first() {
    let server = MockServer::start().await;
    let mut draft = received("draft", "c-draft", "2026-12-01T00:00:00Z");
    draft["isDraft"] = json!(true);
    serve(
        &server,
        "/v1.0/me/mailFolders/inbox/messages",
        json!({"value":[
            received("b-late", "c-two", "2026-12-04T00:00:00Z"),
            received("a-reply", "c-one", "2026-12-03T00:00:00Z"),
            received("a-first", "c-one", "2026-12-02T00:00:00Z"),
            draft,
        ]}),
    )
    .await;
    let client = client(&server);
    let threads = client.inbox_preview(usize::MAX).await.unwrap();
    let shape: Vec<(String, Vec<String>)> = threads
        .iter()
        .map(|thread| {
            (
                thread.id.clone(),
                thread.messages.iter().map(|m| m.id.clone()).collect(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            ("a-first".into(), vec!["a-first".into(), "a-reply".into()]),
            ("b-late".into(), vec!["b-late".into()]),
        ]
    );
    assert_eq!(client.inbox_preview(1).await.unwrap().len(), 1);
    dispatched(&server, &["inbox-preview", "--limit", "1"])
        .await
        .unwrap();

    let undated = MockServer::start().await;
    let mut message = record("undated");
    message.as_object_mut().unwrap().remove("receivedDateTime");
    serve(
        &undated,
        "/v1.0/me/mailFolders/inbox/messages",
        json!({"value":[message]}),
    )
    .await;
    assert!(self::client(&undated)
        .inbox_preview(5)
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("no timestamp"));
}

#[tokio::test]
async fn search_headers_and_drafts_commands_read_the_mailbox() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .and(query_param("$search", "\"Example\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[
            received("one", "shared", "2026-12-02T00:00:00Z"),
            received("two", "shared", "2026-12-03T00:00:00Z"),
            received("three", "other", "2026-12-04T00:00:00Z"),
        ]})))
        .expect(3)
        .mount(&server)
        .await;
    let mut draft = record("draft-one");
    draft["isDraft"] = json!(true);
    serve(
        &server,
        "/v1.0/me/mailFolders/drafts/messages",
        json!({"value":[draft, record("sent-one")]}),
    )
    .await;
    let client = client(&server);
    let threads = client.search("Example", false).await.unwrap();
    assert_eq!(
        threads.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        ["one", "three"]
    );
    assert_eq!(threads[0].snippet.as_deref(), Some("Example"));
    dispatched(&server, &["search", "Example"]).await.unwrap();
    dispatched(&server, &["headers", "Example", "--all"])
        .await
        .unwrap();
    dispatched(&server, &["drafts"]).await.unwrap();
    assert!(client
        .search_messages("bad\u{7}query", false)
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("invalid Outlook search query"));
    assert_eq!(
        client.profile().await.unwrap().email_address,
        "owner@example.test"
    );
}

#[tokio::test]
async fn read_prints_a_draft_alone_and_a_received_message_with_its_conversation() {
    let server = MockServer::start().await;
    let mut draft = record("draft-one");
    draft["isDraft"] = json!(true);
    draft["body"] = json!({"contentType":"text","content":"Unsent"});
    serve(&server, "/v1.0/me/messages/draft-one", draft).await;
    serve(
        &server,
        "/v1.0/me/messages/message-one",
        record("message-one"),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .and(query_param(
            "$filter",
            "conversationId eq 'synthetic-conversation'",
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"value":[record("message-one")]})),
        )
        .expect(2)
        .mount(&server)
        .await;
    dispatched(&server, &["read", "draft-one"]).await.unwrap();
    dispatched(&server, &["read", "message-one"]).await.unwrap();
    let thread = client(&server).thread("message-one").await.unwrap();
    assert_eq!(thread.id, "message-one");
    let headers = thread.messages[0]
        .payload
        .as_ref()
        .unwrap()
        .headers
        .as_ref()
        .unwrap();
    assert!(headers
        .iter()
        .any(|h| h.name == "From" && h.value == "sender@example.test"));
}

#[tokio::test]
async fn a_conversation_must_contain_only_its_own_messages_and_the_source() {
    let server = MockServer::start().await;
    let client = client(&server);
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[
            received("other", "another-conversation", "2026-12-02T00:00:00Z")
        ]})))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[
            record("sibling")
        ]})))
        .mount(&server)
        .await;
    let seed = || serde_json::from_value::<Message>(record("message-one")).unwrap();
    assert!(client
        .conversation_from(seed())
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("different conversation"));
    assert!(client
        .conversation_from(seed())
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("did not return the source message"));
    let mut orphan = record("orphan");
    orphan["conversationId"] = json!("");
    assert!(client
        .conversation_from(serde_json::from_value(orphan).unwrap())
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("no Outlook conversation reference"));
}

#[tokio::test]
async fn graph_failures_and_empty_mime_are_reported() {
    let server = MockServer::start().await;
    let client = client(&server);
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/refused"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/garbled"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/empty/$value"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    assert!(client
        .message("refused")
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("refused the request (403"));
    assert!(client
        .message("garbled")
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("invalid mailbox response"));
    assert!(client
        .raw_message_bytes("empty")
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("empty Outlook MIME copy"));
    let offline = Client {
        base: Url::parse("http://127.0.0.1:1/v1.0").unwrap(),
        ..self::client(&server)
    };
    assert!(offline
        .message("anything")
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("could not reach"));
    let message: Message = serde_json::from_value(json!({
        "id":"draft", "conversationId":"c", "isDraft":true, "hasAttachments":true,
        "body":{"contentType":"text","content":"Body"}
    }))
    .unwrap();
    assert!(prepared_message(&client, &message)
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("drafts are not filed"));
    let normalized = message.normalized();
    assert_eq!(normalized.label_ids, ["DRAFT"]);
    assert!(normalized.internal_date.is_none());
    let payload = normalized.payload.unwrap();
    assert_eq!(
        payload.parts.unwrap()[0].filename.as_deref(),
        Some("see original message for attachments")
    );
}

#[tokio::test]
async fn save_writes_the_mime_copy_once_and_disambiguates_a_different_message() {
    let server = MockServer::start().await;
    serve(
        &server,
        "/v1.0/me/messages/message-one",
        record("message-one"),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(MIME))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    let changed = [MIME, b"Changed body\r\n"].concat();
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(changed.clone()))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_str().unwrap();
    for _ in 0..3 {
        dispatched(&server, &["save", "message-one", "--dir", folder])
            .await
            .unwrap();
    }
    let mut saved: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
        .collect();
    saved.sort();
    assert_eq!(saved, [MIME.to_vec(), changed]);
    assert!(dispatched(
        &server,
        &["save", "message-one", "--dir", folder, "--name", "../x.eml"]
    )
    .await
    .is_err());
}

#[tokio::test]
async fn attachments_writes_each_mime_attachment_to_the_folder() {
    const WITH_FILE: &[u8] = b"From: sender@example.test\r\nTo: owner@example.test\r\nSubject: Files\r\nDate: Thu, 09 Oct 2025 00:03:00 +0100\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n--b\r\nContent-Type: text/plain; name=notes.txt\r\nContent-Disposition: attachment; filename=notes.txt\r\n\r\nsynthetic notes\r\n--b--\r\n";
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(WITH_FILE))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_str().unwrap();
    dispatched(&server, &["attachments", "message-one", "--dir", folder])
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("notes.txt")).unwrap(),
        b"synthetic notes"
    );
    let empty = tempfile::tempdir().unwrap();
    dispatched(
        &server,
        &[
            "attachments",
            "message-one",
            "--dir",
            empty.path().to_str().unwrap(),
            "--only",
            "*.pdf",
        ],
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read_dir(empty.path()).unwrap().count(), 0);
    let escaping = String::from_utf8_lossy(WITH_FILE).replace("=notes.txt", "=\"../notes.txt\"");
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-two/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_string(escaping))
        .mount(&server)
        .await;
    let line = [
        "attachments",
        "message-two",
        "--dir",
        empty.path().to_str().unwrap(),
    ];
    let error = dispatched(&server, &line).await.unwrap_err();
    assert!(error.to_string().contains("path separator"), "{error:#}");
}

#[tokio::test]
async fn unsupported_commands_and_options_are_refused_before_graph() {
    let server = MockServer::start().await;
    let body = tempfile::NamedTempFile::new().unwrap();
    let body = body.path().to_str().unwrap();
    for (args, expected) in [
        (vec!["route"], "unavailable for the Firm's Outlook provider"),
        (
            vec!["draft", "--body-file", body, "--attach-notation", "n.md"],
            "plain text and local file attachments",
        ),
        (
            vec![
                "draft",
                "--body-file",
                body,
                "--thread",
                "a",
                "--draft-id",
                "b",
            ],
            "use --thread to create a reply",
        ),
        (
            vec!["parse", "message-one", "--mailbox", "x@example.test"],
            "apply only to a local .eml",
        ),
    ] {
        let error = dispatched(&server, &args).await.err().unwrap().to_string();
        assert!(error.contains(expected), "{args:?}: {error}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_draft_command_creates_a_reply_with_the_unsigned_body() {
    let graph = MockServer::start().await;
    let source = record("source-message");
    serve(&graph, "/v1.0/me/messages/source-message", source).await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages/source-message/createReply"))
        .and(wiremock::matchers::body_json(json!({
            "message":{"body":{"contentType":"Text","content":"Synthetic reply"}}
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"reply-draft"})))
        .expect(1)
        .mount(&graph)
        .await;
    let mut draft = record("reply-draft");
    draft["isDraft"] = json!(true);
    draft["toRecipients"] = json!([{"emailAddress":{"address":"sender@example.test"}}]);
    draft["body"] = json!({"contentType":"text","content":"Synthetic reply\r\n\r\nQuoted"});
    serve(&graph, "/v1.0/me/messages/reply-draft", draft).await;
    let dir = tempfile::tempdir().unwrap();
    let body = dir.path().join("reply.txt");
    std::fs::write(&body, "Synthetic reply").unwrap();
    dispatched(
        &graph,
        &[
            "draft",
            "--thread",
            "source-message",
            "--body-file",
            body.to_str().unwrap(),
            "--no-signature",
        ],
    )
    .await
    .unwrap();
    graph.verify().await;
}

#[tokio::test]
async fn a_reply_source_must_be_received_with_a_foreign_reply_address() {
    let server = MockServer::start().await;
    let client = client(&server);
    let mut draft = record("draft-source");
    draft["isDraft"] = json!(true);
    serve(&server, "/v1.0/me/messages/draft-source", draft).await;
    let mut own = record("own-source");
    own["from"] = json!({"emailAddress":{"address":"Owner@Example.test"}});
    serve(&server, "/v1.0/me/messages/own-source", own).await;
    for (source, expected) in [
        ("draft-source", "received Outlook message"),
        ("own-source", "valid reply recipients"),
    ] {
        let error = client
            .reply(source, "Body")
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(expected), "{error}");
    }
    assert!(client
        .reply("own-source", "  ")
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("reply body is empty"));
}

/// Run a parsed `navigator mail` command for the Firm of `binding(1, …)`
/// against `server`, which answers both Graph and the Navigator site.
async fn dispatched_on_site(server: &MockServer, args: &[&str]) -> Result<()> {
    dispatched_for(server, args, Some(&server.uri())).await
}

/// The Navigator document doors one Outlook filing reads and writes.
async fn filing_doors(server: &MockServer, project_id: Uuid) {
    let asset = Uuid::from_u128(5);
    let documents = format!("/app/api/projects/{project_id}/documents");
    let version = json!({
        "asset_id":asset, "version":1, "created_at":"2026-12-05T00:00:00Z",
        "sha256":model::documents::sha256_hex(MIME),"size_bytes":MIME.len()
    });
    let mut revision = version.clone();
    revision["filename"] = json!("2025.10.09_Example.eml");
    revision["operative"] = json!(true);
    serve(
        server,
        &format!("{documents}/revisions"),
        json!({"kind":"letter","revisions":[revision]}),
    )
    .await;
    serve(server, &documents, json!([])).await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(200))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path(&documents))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "kind":"letter","visibility":"internal","current_version":version
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/app/api/projects/{project_id}/mail/eml")))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "deduped":false, "communication_id":Uuid::from_u128(6),
        })))
        .mount(server)
        .await;
}

/// `mail parse` and `mail file` file Outlook messages only into a Project
/// of the Outlook Firm, refuse a thread that carries attachments, and
/// refuse `--land` without the Project's checkout.
#[tokio::test]
async fn parse_and_file_commands_file_into_a_project_of_the_outlook_firm() {
    if crate::test_paths::run_in_subprocess(concat!(
        module_path!(),
        "::parse_and_file_commands_file_into_a_project_of_the_outlook_firm"
    )) {
        return;
    }
    let project_id = Uuid::from_u128(4);
    let (server, _login) = crate::projects::test_login::site(json!([
        {"id":project_id, "code":"example", "firm_id":Uuid::from_u128(1)},
        {"id":Uuid::from_u128(7), "code":"foreign", "firm_id":Uuid::from_u128(9)},
    ]))
    .await;
    filing_doors(&server, project_id).await;
    serve(
        &server,
        "/v1.0/me/messages/message-one",
        record("message-one"),
    )
    .await;
    let mut attached = record("attached");
    attached["conversationId"] = json!("attached-conversation");
    attached["hasAttachments"] = json!(true);
    serve(&server, "/v1.0/me/messages/attached", attached.clone()).await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .and(query_param(
            "$filter",
            "conversationId eq 'attached-conversation'",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[attached]})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"value":[record("message-one")]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(MIME))
        .mount(&server)
        .await;

    for (args, expected) in [
        (
            vec!["parse", "message-one", "--project", "foreign"],
            "does not belong to the selected Outlook Firm",
        ),
        (
            vec!["file", "message-one", "--project", "example", "--land"],
            "available for Gmail threads",
        ),
        (
            vec!["parse", "message-one", "--project", "example", "--land"],
            "requires this Project's checkout",
        ),
        (
            vec!["file", "attached", "--project", "example"],
            "contains attachments",
        ),
    ] {
        let error = format!(
            "{:#}",
            dispatched_on_site(&server, &args).await.unwrap_err()
        );
        assert!(error.contains(expected), "{args:?}: {error}");
    }
    let parse = [
        "parse",
        "message-one",
        "--project",
        "example",
        "--no-attachments",
    ];
    dispatched_on_site(&server, &parse).await.unwrap();
    dispatched_on_site(&server, &parse[..4]).await.unwrap();
    dispatched_on_site(&server, &["file", "message-one", "--project", "example"])
        .await
        .unwrap();
    let filed = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path().ends_with("/mail/eml"))
        .count();
    assert_eq!(filed, 3, "one filing per command");
    // The body becomes a receipt only where a browser can print it.
    std::env::set_var("CHROME_BINARY", "/nonexistent/navigator-test-chrome");
    let receipt = [&parse[..], &["--body-as", "receipt"]].concat();
    let error = dispatched_on_site(&server, &receipt).await.unwrap_err();
    assert!(format!("{error:#}").contains("CHROME_BINARY"), "{error:#}");
}

/// A reply recorded against a Project is listed under that Project's
/// drafts, and its receipt refuses an edit for a different Project.
#[tokio::test]
async fn a_project_draft_receipt_filters_drafts_and_guards_later_edits() {
    let (graph, _login) = crate::projects::test_login::site(json!([])).await;
    serve(
        &graph,
        "/v1.0/me/messages/source-message",
        record("source-message"),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages/source-message/createReply"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"reply-draft"})))
        .expect(2)
        .mount(&graph)
        .await;
    let mut draft = record("reply-draft");
    draft["isDraft"] = json!(true);
    draft["toRecipients"] = json!([{"emailAddress":{"address":"sender@example.test"}}]);
    draft["body"] = json!({"contentType":"text","content":"Synthetic reply"});
    serve(&graph, "/v1.0/me/messages/reply-draft", draft.clone()).await;
    let mut unrecorded = record("other-draft");
    unrecorded["isDraft"] = json!(true);
    serve(
        &graph,
        "/v1.0/me/mailFolders/drafts/messages",
        json!({"value":[draft, unrecorded]}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let body = dir.path().join("reply.txt");
    std::fs::write(&body, "Synthetic reply").unwrap();
    let body = body.to_str().unwrap();
    let reply = [
        "draft",
        "--thread",
        "source-message",
        "--body-file",
        body,
        "--no-signature",
        "--project",
        "example",
    ];
    dispatched(&graph, &reply).await.unwrap();
    let mailbox = client(&graph).draft_receipt_mailbox();
    assert_eq!(
        super::super::drafts::receipt(&mailbox, "reply-draft")
            .unwrap()
            .project
            .as_deref(),
        Some("example")
    );
    dispatched(&graph, &["drafts", "--project", "example"])
        .await
        .unwrap();
    let error = dispatched(
        &graph,
        &[
            "draft",
            "--draft-id",
            "reply-draft",
            "--body-file",
            body,
            "--no-signature",
            "--project",
            "other",
        ],
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("different Project"), "{error:#}");
    // A receipt that cannot be kept still names the draft Outlook saved.
    let receipts = super::super::setup_path().with_extension("mail-drafts");
    std::fs::remove_dir_all(&receipts).unwrap();
    std::fs::write(&receipts, "").unwrap();
    let error = dispatched(&graph, &reply).await.unwrap_err();
    assert!(error
        .to_string()
        .starts_with("Outlook saved draft reply-draft"));
    graph.verify().await;
}

/// Archiving through a Project reads its Firm Mail Provider first: a Gmail
/// Firm refuses an Outlook link and any reference that needs Outlook.
#[tokio::test]
async fn project_archive_requires_the_projects_firm_to_use_outlook() {
    let server = MockServer::start().await;
    let project = Uuid::from_u128(4);
    Mock::given(method("GET"))
        .and(path("/app/api/mail-provider"))
        .and(query_param("project", project.to_string()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "firm_id":Uuid::from_u128(1), "mail":{"provider":"gmail"},
            "mailbox":"owner@example.test", "project":project
        })))
        .mount(&server)
        .await;
    for (reference, expected) in [
        (
            "https://outlook.office.com/mail/inbox/id/message-one",
            "uses Gmail",
        ),
        ("message-one", "is not Outlook"),
    ] {
        let error = archive_for_project(
            &server.uri(),
            "synthetic-navigator",
            project,
            reference,
            "<synthetic@example.test>",
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
    }
}

#[test]
fn draft_changes_refuse_unsafe_fields_and_ambiguous_attachments() {
    let none: &[String] = &[];
    assert!(
        drafts::DraftChanges::prepare(None, None, none, none, none, &[])
            .unwrap()
            .is_empty()
    );
    assert!(
        drafts::DraftChanges::prepare(None, Some("Two\r\nlines"), none, none, none, &[]).is_err()
    );
    let error = drafts::DraftChanges::prepare(None, None, none, &["colleague".into()], none, &[])
        .err()
        .unwrap();
    assert!(error.to_string().contains("mailbox addresses"), "{error:#}");
    let fixture = tempfile::tempdir().unwrap();
    for folder in ["one", "two"] {
        std::fs::create_dir(fixture.path().join(folder)).unwrap();
        std::fs::write(
            fixture.path().join(folder).join("example.txt"),
            b"synthetic",
        )
        .unwrap();
    }
    let twins = [
        fixture.path().join("one/example.txt"),
        fixture.path().join("two/example.txt"),
    ];
    let error = drafts::DraftChanges::prepare(None, None, none, none, none, &twins)
        .err()
        .unwrap();
    assert!(error.to_string().contains("distinct"), "{error:#}");
    let error = drafts::DraftChanges::prepare(
        None,
        None,
        none,
        none,
        none,
        &[fixture.path().join("missing.txt")],
    )
    .err()
    .unwrap();
    assert!(
        error
            .to_string()
            .contains("inspect Outlook draft attachment"),
        "{error:#}"
    );
}

fn unsent(id: &str) -> serde_json::Value {
    let mut draft = record(id);
    draft["isDraft"] = json!(true);
    draft["body"] = json!({"contentType":"text","content":"Draft text"});
    draft["toRecipients"] = json!([{"emailAddress":{"address":"sender@example.test"}}]);
    draft
}

#[tokio::test]
async fn a_draft_edit_refuses_sent_messages_and_drafts_without_their_own_text() {
    let graph = MockServer::start().await;
    let client = client(&graph);
    let empty =
        || drafts::DraftChanges::prepare(Some("Revised".into()), None, &[], &[], &[], &[]).unwrap();
    let error = client.update_draft("", empty()).await.err().unwrap();
    assert!(
        error.to_string().contains("valid Outlook draft ID"),
        "{error:#}"
    );
    serve(
        &graph,
        "/v1.0/me/messages/sent-message",
        record("sent-message"),
    )
    .await;
    let error = client
        .update_draft("sent-message", empty())
        .await
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("not an unsent draft"),
        "{error:#}"
    );
    serve(
        &graph,
        "/v1.0/me/messages/plain-draft",
        unsent("plain-draft"),
    )
    .await;
    let error = client
        .update_draft("plain-draft", empty())
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("draft's own text"), "{error:#}");
    let mut mismatched = unsent("mismatched-draft");
    mismatched["uniqueBody"] = json!({"contentType":"text","content":"Other text"});
    serve(&graph, "/v1.0/me/messages/mismatched-draft", mismatched).await;
    let error = client
        .update_draft("mismatched-draft", empty())
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("quoted history"), "{error:#}");
}

#[tokio::test]
async fn a_subject_or_recipient_edit_patches_only_that_field_and_checks_the_readback() {
    let graph = MockServer::start().await;
    let client = client(&graph);
    let route = "/v1.0/me/messages/existing-draft";
    let mut readback = unsent("existing-draft");
    readback["toRecipients"] = json!([{"emailAddress":{"address":"Colleague@Example.test"}}]);
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(unsent("existing-draft")))
        .up_to_n_times(1)
        .mount(&graph)
        .await;
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(readback))
        .mount(&graph)
        .await;
    Mock::given(method("PATCH"))
        .and(path(route))
        .and(wiremock::matchers::body_json(json!({
            "toRecipients":[{"emailAddress":{"address":"colleague@example.test"}}]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&graph)
        .await;
    let changes = drafts::DraftChanges::prepare(
        None,
        None,
        &["colleague@example.test".into()],
        &[],
        &[],
        &[],
    )
    .unwrap();
    let draft = client
        .update_draft("existing-draft", changes)
        .await
        .unwrap();
    assert_eq!(draft.subject.as_deref(), Some("Example"));

    // A draft with no subject or body yet has neither to keep.
    let bare = "/v1.0/me/messages/bare-draft";
    let mut unwritten = unsent("bare-draft");
    unwritten["subject"] = json!(null);
    unwritten["body"] = json!(null);
    unwritten["toRecipients"] = json!([{"emailAddress":{"address":"colleague@example.test"}}]);
    serve(&graph, bare, unwritten).await;
    Mock::given(method("PATCH"))
        .and(path(bare))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&graph)
        .await;
    let to = ["colleague@example.test".into()];
    let changes = drafts::DraftChanges::prepare(None, None, &to, &[], &[], &[]).unwrap();
    let draft = client.update_draft("bare-draft", changes).await.unwrap();
    assert_eq!(draft.subject, None);
    Mock::given(method("PATCH"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&graph)
        .await;

    let changes = drafts::DraftChanges::prepare(None, Some("Renamed"), &[], &[], &[], &[]).unwrap();
    let error = client
        .update_draft("existing-draft", changes)
        .await
        .err()
        .unwrap();
    assert!(
        format!("{error:#}").contains("subject differs"),
        "{error:#}"
    );
    let changes =
        drafts::DraftChanges::prepare(None, None, &[], &["other@example.test".into()], &[], &[])
            .unwrap();
    let error = client
        .update_draft("existing-draft", changes)
        .await
        .err()
        .unwrap();
    assert!(
        format!("{error:#}").contains("recipients differ"),
        "{error:#}"
    );
}

#[tokio::test]
async fn an_attachment_edit_keeps_matching_files_and_removes_the_rest() {
    let graph = MockServer::start().await;
    let outlook = client(&graph);
    let fixture = tempfile::tempdir().unwrap();
    let kept = fixture.path().join("kept.txt");
    let added = fixture.path().join("added.txt");
    std::fs::write(&kept, b"synthetic").unwrap();
    std::fs::write(&added, b"synthetic").unwrap();
    serve(
        &graph,
        "/v1.0/me/messages/existing-draft",
        unsent("existing-draft"),
    )
    .await;
    let route = "/v1.0/me/messages/existing-draft/attachments";
    let file = |id: &str, name: &str| json!({"id":id, "name":name, "contentType":"text/plain", "contentBytes":"c3ludGhldGlj"});
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"value":[file("kept-id", "kept.txt"), file("stale-id", "stale.txt")]}),
        ))
        .up_to_n_times(1)
        .mount(&graph)
        .await;
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"value":[file("kept-id", "kept.txt"), file("added-id", "added.txt")]}),
        ))
        .mount(&graph)
        .await;
    Mock::given(method("POST"))
        .and(path(route))
        .and(wiremock::matchers::body_partial_json(
            json!({"name":"added.txt"}),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(file("added-id", "added.txt")))
        .expect(1)
        .mount(&graph)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{route}/stale-id")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&graph)
        .await;
    let changes =
        drafts::DraftChanges::prepare(None, None, &[], &[], &[], &[kept.clone(), added]).unwrap();
    assert!(
        outlook
            .update_draft("existing-draft", changes)
            .await
            .unwrap()
            .is_draft
    );
    graph.verify().await;

    let paged = MockServer::start().await;
    serve(
        &paged,
        "/v1.0/me/messages/existing-draft",
        unsent("existing-draft"),
    )
    .await;
    serve(
        &paged,
        route,
        json!({"value":[], "@odata.nextLink":"https://graph.example.test/next"}),
    )
    .await;
    let changes = drafts::DraftChanges::prepare(None, None, &[], &[], &[], &[kept]).unwrap();
    let error = client(&paged)
        .update_draft("existing-draft", changes)
        .await
        .err()
        .unwrap();
    assert!(
        format!("{error:#}").contains("more attachments"),
        "{error:#}"
    );
}

#[tokio::test]
async fn a_new_draft_needs_a_body() {
    let graph = MockServer::start().await;
    let changes = drafts::DraftChanges::prepare(None, Some("Example"), &[], &[], &[], &[]).unwrap();
    let error = client(&graph).create_draft(changes).await.err().unwrap();
    assert!(error.to_string().contains("--body-file"), "{error:#}");
}

#[tokio::test]
async fn the_draft_command_creates_a_new_draft_and_edits_it_by_id() {
    let graph = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages"))
        .and(wiremock::matchers::body_json(json!({
            "subject":"Example", "body":{"contentType":"Text","content":"Draft text"}
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"new-draft"})))
        .expect(1)
        .mount(&graph)
        .await;
    serve(&graph, "/v1.0/me/messages/new-draft", unsent("new-draft")).await;
    Mock::given(method("PATCH"))
        .and(path("/v1.0/me/messages/new-draft"))
        .and(wiremock::matchers::body_json(json!({"subject":"Example"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&graph)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let body = dir.path().join("draft.txt");
    std::fs::write(&body, "Draft text").unwrap();
    let body = body.to_str().unwrap();
    dispatched(
        &graph,
        &[
            "draft",
            "--body-file",
            body,
            "--subject",
            "Example",
            "--no-signature",
        ],
    )
    .await
    .unwrap();
    dispatched(
        &graph,
        &[
            "draft",
            "--draft-id",
            "new-draft",
            "--subject",
            "Example",
            "--no-signature",
        ],
    )
    .await
    .unwrap();
    let nobody = ["draft", "--body-file", body, "--to", "nobody"];
    let line = [&nobody[..], &["--no-signature"]].concat();
    assert!(dispatched(&graph, &line).await.is_err());
    graph.verify().await;
}

#[tokio::test]
async fn a_conversation_reads_oldest_first_across_pages() {
    let graph = MockServer::start().await;
    serve(
        &graph,
        "/v1.0/me/messages/later",
        received("later", "synthetic-conversation", "2026-12-05T10:00:00Z"),
    )
    .await;
    let next = format!("{}/v1.0/me/messages?page=2", graph.uri());
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[
            received("earlier", "synthetic-conversation", "2026-12-05T09:00:00Z"),
            received("later", "synthetic-conversation", "2026-12-05T10:00:00Z")
        ]})))
        .mount(&graph)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value":[received("later", "synthetic-conversation", "2026-12-05T10:00:00Z")],
            "@odata.nextLink": next
        })))
        .mount(&graph)
        .await;
    let ids: Vec<_> = client(&graph)
        .conversation("later")
        .await
        .unwrap()
        .into_iter()
        .map(|message| message.id)
        .collect();
    assert_eq!(ids, ["earlier", "later"]);
}

#[tokio::test]
async fn save_uses_a_chosen_name() {
    let server = MockServer::start().await;
    serve(
        &server,
        "/v1.0/me/messages/message-one",
        record("message-one"),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/message-one/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(MIME))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_str().unwrap();
    dispatched(
        &server,
        &[
            "save",
            "message-one",
            "--dir",
            folder,
            "--name",
            "2025.10.09_chosen.eml",
        ],
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("2025.10.09_chosen.eml")).unwrap(),
        MIME
    );
}

#[tokio::test]
async fn graph_paging_stops_at_the_page_limit_and_generic_draft_saving_is_refused() {
    let server = MockServer::start().await;
    let uri = server.uri();
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages"))
        .respond_with(move |request: &wiremock::Request| {
            let skip: usize = request
                .url
                .query_pairs()
                .find(|(key, _)| key == "$skip")
                .map_or(0, |(_, value)| value.parse().unwrap());
            ResponseTemplate::new(200).set_body_json(json!({
                "value": [],
                "@odata.nextLink": format!("{uri}/v1.0/me/messages?$skip={}", skip + 1)
            }))
        })
        .mount(&server)
        .await;
    let client = client(&server);
    let error = client.search("subject:Example", true).await.unwrap_err();
    assert!(error.to_string().contains("page limit"), "{error}");
    assert_eq!(server.received_requests().await.unwrap().len(), MAX_PAGES);

    let profile = client.profile().await.unwrap();
    assert_eq!(profile.email_address, "owner@example.test");
    let draft = DraftMessage {
        id: None,
        thread_id: None,
        raw: String::new(),
    };
    assert!(client
        .save_draft(&draft)
        .await
        .unwrap_err()
        .to_string()
        .contains("unavailable"));
}

/// A signed draft body takes the deployment's stored signature, falls back
/// to the environment's when the deployment has none, and otherwise refuses.
#[tokio::test]
async fn a_signed_body_uses_the_stored_signature_then_the_environment_fallback() {
    let server = MockServer::start().await;
    let base = server.uri();
    let _login = crate::test_paths::stored_login(&base);
    serve(
        &server,
        "/app/api/mail-signature",
        json!({"person_id": Uuid::from_u128(2), "body": "Stored Lawyer", "updated_at": null}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let body = dir.path().join("body.txt");
    std::fs::write(&body, "Thank you for writing.\n").unwrap();
    let mailbox = "owner@example.test";
    let host = Some(base.as_str());
    assert_eq!(
        drafts::signed_body(None, mailbox, host, false)
            .await
            .unwrap(),
        None
    );
    let unsigned = drafts::signed_body(Some(&body), mailbox, host, true)
        .await
        .unwrap();
    assert_eq!(unsigned.as_deref(), Some("Thank you for writing.\n"));
    let stored = drafts::signed_body(Some(&body), mailbox, host, false)
        .await
        .unwrap()
        .unwrap();
    assert!(stored.ends_with("Stored Lawyer"), "{stored}");

    // No login for this host: the deployment's signature is unavailable.
    let elsewhere = Some("http://127.0.0.1:9");
    std::env::remove_var("NAVIGATOR_OUTLOOK_SIGNATURE");
    let refused = drafts::signed_body(Some(&body), mailbox, elsewhere, false)
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("use --no-signature"), "{refused}");
    std::env::set_var("NAVIGATOR_OUTLOOK_SIGNATURE", "Fallback Lawyer");
    let fallback = drafts::signed_body(Some(&body), mailbox, elsewhere, false)
        .await
        .unwrap()
        .unwrap();
    // A signature that is only its delimiter names no lawyer.
    std::env::set_var("NAVIGATOR_OUTLOOK_SIGNATURE", "--");
    assert!(drafts::signed_body(Some(&body), mailbox, elsewhere, false)
        .await
        .is_err());
    std::env::remove_var("NAVIGATOR_OUTLOOK_SIGNATURE");
    assert!(fallback.ends_with("Fallback Lawyer"), "{fallback}");
}

/// A Graph refusal fails the listing commands, and an unreadable body file
/// fails a draft before Graph is asked for anything.
#[tokio::test]
async fn listing_commands_report_a_graph_refusal_and_a_draft_needs_a_readable_body() {
    let server = MockServer::start().await;
    for args in [vec!["inbox-preview"], vec!["drafts"]] {
        assert!(dispatched(&server, &args).await.is_err(), "{args:?}");
    }
    let asked = server.received_requests().await.unwrap().len();
    let unreadable = ["draft", "--body-file", "/nonexistent/reply.txt"];
    let error = dispatched(&server, &unreadable).await.unwrap_err();
    assert!(format!("{error:#}").contains("read draft body"));
    assert_eq!(server.received_requests().await.unwrap().len(), asked);
}

/// Inside the Project's own checkout, filing requires the manifest's host to
/// be the selected one.
#[tokio::test]
async fn a_checkout_files_only_against_the_host_its_manifest_names() {
    let name = "::a_checkout_files_only_against_the_host_its_manifest_names";
    if crate::test_paths::run_in_subprocess(&format!("{}{name}", module_path!())) {
        return;
    }
    let project_id = Uuid::from_u128(4);
    let firm = Uuid::from_u128(1);
    let (server, _login) = crate::projects::test_login::site(json!([
        {"id":project_id, "code":"example", "firm_id":firm},
    ]))
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::env::set_current_dir(dir.path()).unwrap();
    let base = server.uri();
    let declare = |host: &str| {
        let manifest = format!("project:\n  host: {host}\n  name: example\n");
        std::fs::write("navigator.yaml", manifest).unwrap();
    };
    declare(&base);
    let filed = filing_project(Some("example"), Some(&base), firm)
        .await
        .unwrap();
    assert_eq!(checkout(&filed), Some(Path::new(".")));
    // The checkout is no Git repository, so nothing could land from it.
    let line = ["parse", "message-one", "--project", "example", "--land"];
    let error = dispatched_for(&server, &line, Some(&base))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("git"), "{error:#}");
    declare("http://127.0.0.1:1");
    let error = filing_project(Some("example"), Some(&base), firm)
        .await
        .err()
        .unwrap();
    let message = error.to_string();
    assert!(
        message.contains("differs from the Project checkout"),
        "{message}"
    );
}

#[test]
fn a_reference_that_is_neither_an_id_nor_a_link_is_refused() {
    let error = message_id("not a link").unwrap_err();
    assert!(error.to_string().starts_with("use an Outlook message link"));
}

#[tokio::test]
async fn a_mime_copy_cut_short_is_refused() {
    let server = MockServer::start().await;
    let base = crate::test_paths::hangs_up_mid_body().await;
    let short = Client {
        base: Url::parse(&format!("{base}/v1.0")).unwrap(),
        ..client(&server)
    };
    let error = short.raw_message_bytes("message-one").await.err().unwrap();
    assert!(error
        .to_string()
        .contains("could not read the Outlook MIME"));
}

/// A reply that also changes its subject saves the reply first and then edits
/// that same draft.
#[tokio::test]
async fn a_reply_with_a_new_subject_edits_the_draft_it_created() {
    let graph = MockServer::start().await;
    serve(
        &graph,
        "/v1.0/me/messages/source-message",
        record("source-message"),
    )
    .await;
    let edited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = edited.clone();
    Mock::given(method("GET"))
        .and(path("/v1.0/me/messages/reply-draft"))
        .respond_with(move |_: &wiremock::Request| {
            let mut draft = unsent("reply-draft");
            if seen.load(std::sync::atomic::Ordering::SeqCst) {
                draft["subject"] = json!("Revised subject");
            }
            ResponseTemplate::new(200).set_body_json(draft)
        })
        .mount(&graph)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages/source-message/createReply"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"reply-draft"})))
        .mount(&graph)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/v1.0/me/messages/reply-draft"))
        .and(wiremock::matchers::body_json(
            json!({"subject":"Revised subject"}),
        ))
        .respond_with(move |_: &wiremock::Request| {
            edited.store(true, std::sync::atomic::Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(json!({}))
        })
        .expect(1)
        .mount(&graph)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let body = dir.path().join("reply.txt");
    std::fs::write(&body, "Draft text").unwrap();
    dispatched(
        &graph,
        &[
            "draft",
            "--thread",
            "source-message",
            "--body-file",
            body.to_str().unwrap(),
            "--subject",
            "Revised subject",
            "--no-signature",
        ],
    )
    .await
    .unwrap();
    graph.verify().await;
}

/// Outlook keeps the draft even when it reads back differently, so the error
/// names the draft to review.
#[tokio::test]
async fn a_new_draft_that_reads_back_differently_names_the_saved_draft() {
    let graph = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/me/messages"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"new-draft"})))
        .mount(&graph)
        .await;
    serve(&graph, "/v1.0/me/messages/new-draft", unsent("new-draft")).await;
    let changes = drafts::DraftChanges::prepare(
        Some("Other text".into()),
        Some("Example"),
        &["sender@example.test".into()],
        &[],
        &[],
        &[],
    )
    .unwrap();
    let error = client(&graph).create_draft(changes).await.err().unwrap();
    assert!(format!("{error:#}").contains("draft new-draft could not be confirmed"));
}
