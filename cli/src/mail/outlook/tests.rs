use super::*;
use serde_json::json;
use uuid::Uuid;
use wiremock::{
    matchers::{header, method, path, query_param},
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
    ] {
        assert_eq!(message_id(link).unwrap(), "AAMk-_1==");
    }
    for link in [
        "https://outlook.office.com.evil.example/mail/inbox/id/AAMk",
        "https://user@outlook.office.com/mail/inbox/id/AAMk",
        "https://outlook.office.com:12345/mail/inbox/id/AAMk",
        "https://outlook.office.com/mail/inbox/id/%2E%2E",
        "https://outlook.office.com/mail/inbox",
    ] {
        assert!(message_id(link).is_err(), "{link}");
    }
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
        .and(header(
            "Prefer",
            "IdType=\"ImmutableId\", outlook.body-content-type=\"text\"",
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
        "sha256":model::documents::sha256_hex(MIME),"size_bytes":MIME.len(),
        "filename":"2025.10.09_Example.eml","operative":true
    });
    Mock::given(method("GET"))
        .and(path(format!("{documents}/revisions")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"kind":"letter","revisions":[version]})),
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
