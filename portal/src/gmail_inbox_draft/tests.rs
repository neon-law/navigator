use mail_parser::MessageParser;

#[test]
fn a_gmail_reply_has_the_verified_recipient_subject_and_thread_headers() {
    let headers = super::ReplyHeaders {
        from: "contact@example.test".into(),
        subject: "Synthetic record".into(),
        message_id: "message@example.test".into(),
        references: vec!["prior@example.test".into()],
    };
    let bytes = headers.mime("lawyer@example.test", "Synthetic reply");
    let message = MessageParser::default().parse(&bytes).unwrap();
    assert_eq!(message.subject(), Some("Re: Synthetic record"));
    assert_eq!(
        message.to().unwrap().first().unwrap().address(),
        Some("contact@example.test")
    );
    assert_eq!(
        message.in_reply_to().unwrap().first().unwrap(),
        "message@example.test"
    );
    assert_eq!(
        message.references().unwrap().iter().collect::<Vec<_>>(),
        &["prior@example.test", "message@example.test"]
    );
    assert_eq!(message.body_text(0).unwrap(), "Synthetic reply");
}

use base64::{engine::general_purpose, Engine as _};
use serde_json::{json, Value};
use store::inbox_draft_submissions::{self as submissions, Scope};
use store::persons;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::gmail_inbox_archive::{tests::archive_fixture, Gmail};

fn source_thread() -> Value {
    json!({"id":"thread","messages":[{
        "id":"original",
        "threadId":"thread",
        "labelIds":["INBOX"],
        "payload":{"headers":[
            {"name":"From","value":"Sender <sender@example.test>"},
            {"name":"Message-ID","value":"<verified@example.test>"},
            {"name":"Subject","value":"Synthetic receipt"},
            {"name":"References","value":"<prior@example.test>"}
        ]}
    }]})
}

async fn gmail_server(email: &str) -> (MockServer, Gmail) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/profile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"emailAddress":email})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/threads/thread"))
        .respond_with(ResponseTemplate::new(200).set_body_json(source_thread()))
        .mount(&server)
        .await;
    let gmail = Gmail {
        http: reqwest::Client::new(),
        root: server.uri(),
        token: "synthetic-token".into(),
    };
    (server, gmail)
}

#[tokio::test]
async fn gmail_draft_creation_replays_safely_and_rechecks_the_personal_mailbox() {
    store::test_support::with_native_application_fixture(|db, _| async move {
        let fixture = archive_fixture(db.clone()).await;
        let target = &fixture.target;
        let scope = Scope {
            submission: Uuid::now_v7(),
            actor: fixture.owner,
            conversation: target.conversation.id,
            mailbox: target.conversation.mailbox_id.unwrap(),
            message: target.messages[0].id,
            thread: &target.thread_id,
        };
        submissions::begin(scope, "Synthetic reply").await.unwrap();

        let (wrong, wrong_gmail) = gmail_server("wrong@example.test").await;
        assert!(matches!(
            super::create_verified(&fixture.state, scope, target, &wrong_gmail).await,
            Err(super::DraftError::Account)
        ));
        assert!(wrong.received_requests().await.unwrap().iter().all(|request| request.method.as_str() == "GET"));

        let (server, gmail) = gmail_server("owner@example.test").await;
        Mock::given(method("POST"))
            .and(path("/drafts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"provider-draft", "message":{"id":"draft-message","threadId":"thread","labelIds":["DRAFT"]}
            })))
            .expect(1)
            .mount(&server)
            .await;
        super::create_verified(&fixture.state, scope, target, &gmail).await.unwrap();
        super::create_verified(&fixture.state, scope, target, &gmail).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let mutations = requests.iter().filter(|r| r.method.as_str() != "GET").collect::<Vec<_>>();
        assert_eq!(mutations.len(), 1);
        assert_eq!(mutations[0].url.path(), "/drafts");
        let draft: Value = serde_json::from_slice(&mutations[0].body).unwrap();
        assert_eq!(draft["message"]["threadId"], "thread");
        let raw = general_purpose::URL_SAFE_NO_PAD.decode(draft["message"]["raw"].as_str().unwrap()).unwrap();
        let message = MessageParser::default().parse(&raw).unwrap();
        assert_eq!(message.subject(), Some("Re: Synthetic receipt"));
        assert_eq!(message.in_reply_to().unwrap().first(), Some("verified@example.test"));
        assert_eq!(message.to().unwrap().first().unwrap().address(), Some("sender@example.test"));
        assert_eq!(message.body_text(0).as_deref(), Some("Synthetic reply"));

        let uncertain_scope = Scope { submission: Uuid::now_v7(), ..scope };
        submissions::begin(uncertain_scope, "Try a different reply").await.unwrap();
        let (failure, failing_gmail) = gmail_server("owner@example.test").await;
        Mock::given(method("POST"))
            .and(path("/drafts"))
            .respond_with(ResponseTemplate::new(500))
            .expect(1)
            .mount(&failure)
            .await;
        for _ in 0..2 {
            assert!(matches!(
                super::create_verified(&fixture.state, uncertain_scope, target, &failing_gmail).await,
                Err(super::DraftError::Uncertain)
            ));
        }
        assert_eq!(failure.received_requests().await.unwrap().iter().filter(|r| r.method.as_str() != "GET").count(), 1);

        let revoked_scope = Scope { submission: Uuid::now_v7(), ..scope };
        submissions::begin(revoked_scope, "Held during consent").await.unwrap();
        persons::set_email_confirmed(&db, fixture.owner, false).await.unwrap();
        let (revoked, revoked_gmail) = gmail_server("owner@example.test").await;
        assert!(matches!(
            super::create_verified(&fixture.state, revoked_scope, target, &revoked_gmail).await,
            Err(super::DraftError::Account)
        ));
        assert!(revoked.received_requests().await.unwrap().iter().all(|request| request.method.as_str() == "GET"));
    }).await;
}

#[test]
fn draft_consent_requires_the_same_browser_session_and_state() {
    use crate::session::{now_unix_secs, SessionData, SessionSource};
    use store::persons::Role;

    let actor = Uuid::now_v7();
    let mut session = SessionData::fresh("owner@example.test", Role::Owner);
    session.person_id = Some(actor);
    let mut consent = super::Consent {
        actor,
        conversation: Uuid::now_v7(),
        submission: Uuid::now_v7(),
        message: Uuid::now_v7(),
        mailbox: Uuid::now_v7(),
        thread: "thread".into(),
        nonce: super::random_token_32(),
        verifier: crate::oauth::pkce_verifier(),
        expires: now_unix_secs() + 60,
        authenticated_at_micros: session.authenticated_at_micros,
    };
    assert!(consent.matches(&session, &consent.nonce));
    assert!(!consent.matches(&session, &super::random_token_32()));
    let mut new_session = session.clone();
    new_session.authenticated_at_micros += 1;
    assert!(!consent.matches(&new_session, &consent.nonce));
    new_session = session.clone();
    new_session.person_id = Some(Uuid::now_v7());
    assert!(!consent.matches(&new_session, &consent.nonce));
    new_session = session.clone();
    new_session.source = SessionSource::Ci;
    assert!(!consent.matches(&new_session, &consent.nonce));
    consent.expires = now_unix_secs() - 1;
    assert!(!consent.matches(&session, &consent.nonce));
}

#[tokio::test]
async fn denied_gmail_consent_erases_the_unsubmitted_reply() {
    use axum::extract::{Query, State};
    use axum::http::StatusCode;
    use axum::Extension;
    use tower_cookies::Cookies;

    use crate::session::{now_unix_secs, SessionData};
    use store::persons::Role;

    store::test_support::with_native_application_fixture(|db, _| async move {
        let fixture = archive_fixture(db).await;
        let target = &fixture.target;
        let mut session = SessionData::fresh("owner@example.test", Role::Owner);
        session.person_id = Some(fixture.owner);
        let consent = super::Consent {
            actor: fixture.owner,
            conversation: target.conversation.id,
            submission: Uuid::now_v7(),
            message: target.messages[0].id,
            mailbox: target.conversation.mailbox_id.unwrap(),
            thread: target.thread_id.clone(),
            nonce: super::random_token_32(),
            verifier: crate::oauth::pkce_verifier(),
            expires: now_unix_secs() + 60,
            authenticated_at_micros: session.authenticated_at_micros,
        };
        submissions::begin(consent.scope(), "Unsubmitted text")
            .await
            .unwrap();
        let cookies = Cookies::default();
        cookies.add(super::cookie(
            fixture
                .state
                .sessions
                .encode_signed_bytes(&serde_json::to_vec(&consent).unwrap()),
        ));
        let response = super::callback(
            State(fixture.state),
            Some(Extension(session)),
            cookies.clone(),
            Query(super::Callback {
                code: None,
                state: consent.nonce.clone(),
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(cookies.get(super::COOKIE).is_none());
        assert!(submissions::claim(consent.scope()).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn gmail_draft_result_requires_the_current_personal_mailbox_owner() {
    use axum::body::to_bytes;
    use axum::extract::{Path, Query, State};
    use axum::http::StatusCode;
    use axum::Extension;

    use crate::session::SessionData;
    use store::persons::Role;

    store::test_support::with_native_application_fixture(|db, _| async move {
        let fixture = archive_fixture(db.clone()).await;
        let target = &fixture.target;
        let scope = Scope {
            submission: Uuid::now_v7(),
            actor: fixture.owner,
            conversation: target.conversation.id,
            mailbox: target.conversation.mailbox_id.unwrap(),
            message: target.messages[0].id,
            thread: &target.thread_id,
        };
        submissions::begin(scope, "Synthetic reply").await.unwrap();

        let mut owner = SessionData::fresh("owner@example.test", Role::Owner);
        owner.person_id = Some(fixture.owner);
        let pending = super::result(
            State(fixture.state.clone()),
            Some(Extension(owner.clone())),
            Path((scope.conversation, scope.submission)),
            Query(super::ResultQuery {
                message: scope.message,
            }),
        )
        .await;
        assert_eq!(pending.status(), StatusCode::NOT_FOUND);

        assert_eq!(
            submissions::claim(scope).await.unwrap().as_deref(),
            Some("Synthetic reply")
        );
        submissions::complete(scope, "draft-message").await.unwrap();

        let result = super::result(
            State(fixture.state.clone()),
            Some(Extension(owner.clone())),
            Path((scope.conversation, scope.submission)),
            Query(super::ResultQuery {
                message: scope.message,
            }),
        )
        .await;
        assert_eq!(result.status(), StatusCode::OK);
        let content = to_bytes(result.into_body(), 16_384).await.unwrap();
        let page = std::str::from_utf8(&content).unwrap();
        assert!(page.contains("https://mail.google.com/mail/u/"));
        assert!(page.contains("#drafts/draft-message"));
        assert!(page.contains("Open the unsent draft in Gmail"));

        persons::set_email_confirmed(&db, fixture.owner, false)
            .await
            .unwrap();
        let revoked = super::result(
            State(fixture.state),
            Some(Extension(owner)),
            Path((scope.conversation, scope.submission)),
            Query(super::ResultQuery {
                message: scope.message,
            }),
        )
        .await;
        assert_eq!(revoked.status(), StatusCode::NOT_FOUND);
    })
    .await;
}

#[tokio::test]
async fn gmail_draft_start_validates_the_source_and_reply_before_consent() {
    use axum::extract::{Form, Path, State};
    use axum::http::{header, StatusCode};
    use axum::Extension;
    use tower_cookies::Cookies;

    use crate::session::SessionData;
    use store::persons::Role;

    store::test_support::with_native_application_fixture(|db, _| async move {
        let fixture = archive_fixture(db).await;
        let conversation = fixture.target.conversation.id;
        let source = fixture.target.messages[0].id;
        let mut owner = SessionData::fresh("owner@example.test", Role::Owner);
        owner.person_id = Some(fixture.owner);

        let cookies = Cookies::default();
        for (message, body, error) in [
            (Uuid::now_v7(), "Synthetic reply", "verify"),
            (source, "", "64"),
        ] {
            let response = super::start(
                State(fixture.state.clone()),
                Some(Extension(owner.clone())),
                cookies.clone(),
                Path(conversation),
                Form(super::DraftForm {
                    submission: Uuid::now_v7(),
                    message,
                    body: body.into(),
                }),
            )
            .await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let location = response.headers()[header::LOCATION].to_str().unwrap();
            assert!(location.starts_with(&format!("/app/inbox/{conversation}?error=")));
            assert!(location.contains(error), "{location}");
            assert!(cookies.get(super::COOKIE).is_none());
        }
    })
    .await;
}
