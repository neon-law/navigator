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

    store::test_support::with_native_application_fixture(|db, pg| async move {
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

        // A stored ID that is no Gmail ID never becomes a link.
        sqlx::query("UPDATE inbox_draft_submission SET gmail_message_id='../draft'")
            .execute(pg.pool())
            .await
            .unwrap();
        let unlinked = super::result(
            State(fixture.state.clone()),
            Some(Extension(owner.clone())),
            Path((scope.conversation, scope.submission)),
            Query(super::ResultQuery {
                message: scope.message,
            }),
        )
        .await;
        assert_eq!(unlinked.status(), StatusCode::NOT_FOUND);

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

fn verified(pairs: &[(&str, &str)]) -> Result<super::ReplyHeaders, super::DraftError> {
    let headers = pairs
        .iter()
        .map(|(name, value)| super::GmailHeader {
            name: (*name).into(),
            value: (*value).into(),
        })
        .collect::<Vec<_>>();
    super::ReplyHeaders::verified(&headers, "source@example.test", "sender@example.test")
}

#[test]
fn reply_headers_accept_only_one_unambiguous_sender_and_subject() {
    let from = ("From", "Sender <sender@example.test>");
    let subject = ("Subject", "Synthetic receipt");
    let long = "x".repeat(501);
    for headers in [
        vec![subject],
        vec![from],
        vec![from, ("from", "sender@example.test"), subject],
        vec![("From", "other@example.test"), subject],
        vec![("From", "sender@example.test, other@example.test"), subject],
        vec![("From", "Sender"), subject],
        vec![from, ("Subject", long.as_str())],
    ] {
        assert!(matches!(
            verified(&headers),
            Err(super::DraftError::Original)
        ));
    }

    let reply = verified(&[
        from,
        subject,
        (
            "References",
            "<prior@example.test> bare@example.test <source@example.test> <a@b@c>",
        ),
    ])
    .unwrap();
    assert_eq!(reply.from, "sender@example.test");
    assert_eq!(reply.subject, "Synthetic receipt");
    assert_eq!(reply.message_id, "source@example.test");
    assert_eq!(reply.references, ["prior@example.test"]);
}

#[test]
fn a_non_ascii_subject_round_trips_and_an_existing_reply_prefix_is_kept() {
    let subject = format!(
        "RE: {}",
        "Résumé for the synthetic récord — ünïcödé "
            .repeat(2)
            .trim_end()
    );
    let headers = super::ReplyHeaders {
        from: "contact@example.test".into(),
        subject: subject.clone(),
        message_id: "message@example.test".into(),
        references: Vec::new(),
    };
    let bytes = headers.mime("lawyer@example.test", "First line\r\nSecond\rThird");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("=?UTF-8?B?"), "{text}");
    let message = MessageParser::default().parse(&bytes).unwrap();
    assert_eq!(message.subject(), Some(subject.as_str()));
    assert_eq!(
        message.references().unwrap().iter().collect::<Vec<_>>(),
        &["message@example.test"]
    );
    assert_eq!(message.body_text(0).unwrap(), "First line\nSecond\nThird");
}

#[test]
fn a_gmail_draft_link_requires_a_plain_mailbox_and_provider_id() {
    let url = super::gmail_draft_url("owner@example.test", "draft-message").unwrap();
    assert_eq!(
        url.as_str(),
        "https://mail.google.com/mail/u/owner@example.test/#drafts/draft-message"
    );
    for mailbox in [
        "owner",
        "@example.test",
        "owner@",
        "owner@example@test",
        "<owner@example.test>",
        "own er@example.test",
        "owner(x)@example.test",
    ] {
        assert!(
            super::gmail_draft_url(mailbox, "draft-message").is_none(),
            "{mailbox}"
        );
    }
    let long = format!("{}@example.test", "a".repeat(250));
    assert!(super::gmail_draft_url(&long, "draft-message").is_none());
    assert!(super::gmail_draft_url("owner@example.test", "draft/../x").is_none());
}

#[tokio::test]
async fn reply_headers_require_one_inbound_original_in_the_same_thread() {
    store::test_support::with_native_application_fixture(|db, _| async move {
        let fixture = archive_fixture(db).await;
        let target = &fixture.target;
        let source = "verified@example.test";
        let original = source_thread()["messages"][0].clone();
        let mut drafted = original.clone();
        drafted["labelIds"] = json!(["DRAFT"]);
        let mut elsewhere = original.clone();
        elsewhere["threadId"] = json!("other");
        let mut bare = original.clone();
        bare["payload"] = Value::Null;
        for (status, thread) in [
            (200, json!({"id":"other","messages":[original.clone()]})),
            (
                200,
                json!({"id":"thread","messages":[original.clone(), original.clone()]}),
            ),
            (
                200,
                json!({"id":"thread","messages":[drafted, elsewhere, bare]}),
            ),
            (500, json!({})),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/threads/thread"))
                .respond_with(ResponseTemplate::new(status).set_body_json(thread))
                .mount(&server)
                .await;
            let gmail = Gmail {
                http: reqwest::Client::new(),
                root: server.uri(),
                token: "synthetic-token".into(),
            };
            let error = super::reply_headers(&gmail, target, source)
                .await
                .err()
                .unwrap();
            let expected = if status == 500 {
                "Gmail authorization or message lookup failed. Try again."
            } else {
                "Navigator could not verify the original Gmail message in this thread."
            };
            assert_eq!(error.to_string(), expected);
        }
    })
    .await;
}

#[tokio::test]
async fn an_unconfirmed_gmail_draft_response_leaves_the_submission_uncertain() {
    store::test_support::with_native_application_fixture(|db, _| async move {
        let fixture = archive_fixture(db).await;
        let target = &fixture.target;
        let scope = Scope {
            submission: Uuid::now_v7(),
            actor: fixture.owner,
            conversation: target.conversation.id,
            mailbox: target.conversation.mailbox_id.unwrap(),
            message: target.messages[0].id,
            thread: &target.thread_id,
        };
        let (_, unknown_gmail) = gmail_server("owner@example.test").await;
        assert!(matches!(
            super::create_verified(&fixture.state, scope, target, &unknown_gmail).await,
            Err(super::DraftError::Uncertain)
        ));

        submissions::begin(scope, "Synthetic reply").await.unwrap();
        let (server, gmail) = gmail_server("OWNER@example.test").await;
        Mock::given(method("POST"))
            .and(path("/drafts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"provider-draft",
                "message":{"id":"draft-message","threadId":"thread","labelIds":["SENT"]}
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            super::create_verified(&fixture.state, scope, target, &gmail).await,
            Err(super::DraftError::Uncertain)
        ));
        assert!(matches!(
            submissions::find(scope).await.unwrap(),
            Some(submissions::Submission::Claimed)
        ));
    })
    .await;
}

#[tokio::test]
async fn gmail_draft_routes_hide_from_missing_or_non_browser_sessions() {
    use axum::extract::{Form, Path, Query, State};
    use axum::http::{header, StatusCode};
    use axum::Extension;
    use tower_cookies::Cookies;

    use crate::session::{SessionData, SessionSource};
    use store::persons::Role;

    store::test_support::with_native_application_fixture(|db, _| async move {
        let fixture = archive_fixture(db).await;
        let conversation = fixture.target.conversation.id;
        let source = fixture.target.messages[0].id;
        let mut owner = SessionData::fresh("owner@example.test", Role::Owner);
        owner.person_id = Some(fixture.owner);
        let mut ci = owner.clone();
        ci.source = SessionSource::Ci;
        let form = |message| {
            Form(super::DraftForm {
                submission: Uuid::now_v7(),
                message,
                body: "Synthetic reply".into(),
            })
        };

        for session in [None, Some(ci)] {
            let response = super::start(
                State(fixture.state.clone()),
                session.map(Extension),
                Cookies::default(),
                Path(conversation),
                form(source),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }

        let stranger = Uuid::now_v7();
        let response = super::start(
            State(fixture.state.clone()),
            Some(Extension(owner.clone())),
            Cookies::default(),
            Path(stranger),
            form(source),
        )
        .await;
        let location = response.headers()[header::LOCATION].to_str().unwrap();
        assert!(location.starts_with(&format!("/app/inbox/{stranger}?error=")));

        let callback = || {
            Query(super::Callback {
                code: Some("synthetic-code".into()),
                state: Uuid::new_v4().to_string(),
            })
        };
        for session in [None, Some(owner.clone())] {
            let response = super::callback(
                State(fixture.state.clone()),
                session.map(Extension),
                Cookies::default(),
                callback(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }

        for (session, conversation) in [(None, conversation), (Some(owner), stranger)] {
            let response = super::result(
                State(fixture.state.clone()),
                session.map(Extension),
                Path((conversation, Uuid::now_v7())),
                Query(super::ResultQuery { message: source }),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    })
    .await;
}

#[tokio::test]
async fn a_mailbox_change_during_consent_refuses_the_draft_before_posting() {
    store::test_support::with_native_application_fixture(|db, _| async move {
        let mut fixture = archive_fixture(db).await;
        let thread = fixture.target.thread_id.clone();
        let scope = Scope {
            submission: Uuid::now_v7(),
            actor: fixture.owner,
            conversation: fixture.target.conversation.id,
            mailbox: fixture.target.conversation.mailbox_id.unwrap(),
            message: fixture.target.messages[0].id,
            thread: &thread,
        };
        submissions::begin(scope, "Synthetic reply").await.unwrap();
        fixture.target.mailbox = "other@example.test".into();
        let (server, gmail) = gmail_server("other@example.test").await;
        assert!(matches!(
            super::create_verified(&fixture.state, scope, &fixture.target, &gmail).await,
            Err(super::DraftError::Account)
        ));
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method.as_str() == "GET"));
        assert!(matches!(
            submissions::find(scope).await.unwrap(),
            Some(submissions::Submission::Pending)
        ));
    })
    .await;
}

/// Sets the Gmail draft OAuth client for one test; the previous environment returns on drop.
struct DraftClient(Vec<(&'static str, Option<String>)>);

impl DraftClient {
    fn set() -> Self {
        let pairs = [
            ("NAVIGATOR_GMAIL_DRAFT_CLIENT_ID", "synthetic-client"),
            ("NAVIGATOR_GMAIL_DRAFT_CLIENT_SECRET", "synthetic-secret"),
            (
                "NAVIGATOR_GMAIL_DRAFT_REDIRECT_URI",
                "https://navigator.example.test/app/inbox/gmail/drafts/callback",
            ),
        ];
        Self(
            pairs
                .iter()
                .map(|(key, value)| {
                    let previous = std::env::var(key).ok();
                    std::env::set_var(key, value);
                    (*key, previous)
                })
                .collect(),
        )
    }
}

impl Drop for DraftClient {
    fn drop(&mut self) {
        for (key, previous) in &self.0 {
            match previous {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn gmail_draft_consent_asks_google_for_the_personal_mailbox_with_pkce() {
    use axum::extract::{Form, Path, Query, State};
    use axum::http::{header, StatusCode};
    use axum::Extension;
    use tower_cookies::Cookies;

    use crate::session::SessionData;
    use store::persons::Role;

    store::test_support::with_native_application_fixture(|db, pg| async move {
        let fixture = archive_fixture(db).await;
        let target = &fixture.target;
        let conversation = target.conversation.id;
        let source = target.messages[0].id;
        let mut owner = SessionData::fresh("owner@example.test", Role::Owner);
        owner.person_id = Some(fixture.owner);
        let start = |submission, cookies: Cookies| {
            super::start(
                State(fixture.state.clone()),
                Some(Extension(owner.clone())),
                cookies,
                Path(conversation),
                Form(super::DraftForm {
                    submission,
                    message: source,
                    body: "Synthetic reply".into(),
                }),
            )
        };
        let location = |response: &axum::response::Response| {
            response.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .to_owned()
        };

        let unconfigured = start(Uuid::now_v7(), Cookies::default()).await;
        assert!(location(&unconfigured).contains("unavailable"));

        let _client = DraftClient::set();
        let submission = Uuid::now_v7();
        let cookies = Cookies::default();
        let response = start(submission, cookies.clone()).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let authorize = url::Url::parse(&location(&response)).unwrap();
        assert_eq!(authorize.host_str(), Some("accounts.google.com"));
        let query = authorize
            .query_pairs()
            .into_owned()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(query["client_id"], "synthetic-client");
        assert_eq!(query["login_hint"], "owner@example.test");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["scope"], super::SCOPES.join(" "));
        let cookie = cookies.get(super::COOKIE).unwrap();
        let consent: super::Consent = serde_json::from_slice(
            &fixture
                .state
                .sessions
                .decode_signed_bytes(cookie.value())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(query["state"], consent.nonce);
        assert_eq!(
            query["code_challenge"],
            crate::oauth::pkce_challenge(&consent.verifier)
        );

        // A consent whose thread no longer matches the conversation is refused before any token exchange.
        let stale = super::Consent {
            thread: "other-thread".into(),
            ..consent
        };
        let stale_cookies = Cookies::default();
        stale_cookies.add(super::cookie(
            fixture
                .state
                .sessions
                .encode_signed_bytes(&serde_json::to_vec(&stale).unwrap()),
        ));
        let refused = super::callback(
            State(fixture.state.clone()),
            Some(Extension(owner.clone())),
            stale_cookies,
            Query(super::Callback {
                code: Some("synthetic-code".into()),
                state: stale.nonce.clone(),
            }),
        )
        .await;
        assert!(location(&refused).starts_with(&format!("/app/inbox/{conversation}?error=")));

        // A submission already saved in Gmail goes straight to its result; one in flight is not restarted.
        let scope = Scope {
            submission: Uuid::now_v7(),
            actor: fixture.owner,
            conversation,
            mailbox: target.conversation.mailbox_id.unwrap(),
            message: source,
            thread: &target.thread_id,
        };
        submissions::begin(scope, "Synthetic reply").await.unwrap();
        submissions::claim(scope).await.unwrap();
        let in_flight = start(scope.submission, Cookies::default()).await;
        assert!(location(&in_flight).contains("error="));
        submissions::complete(scope, "draft-message").await.unwrap();
        let saved = start(scope.submission, Cookies::default()).await;
        assert_eq!(
            location(&saved),
            format!(
                "/app/inbox/{conversation}/gmail/drafts/{}?message={source}",
                scope.submission
            )
        );
        store::test_support::hide_table(&pg, "inbox_draft_submission").await;
        let unrecorded = start(Uuid::now_v7(), Cookies::default()).await;
        store::test_support::restore_table(&pg, "inbox_draft_submission").await;
        assert_eq!(
            location(&unrecorded),
            location(&crate::inbox::redirect_error(
                &super::inbox(conversation),
                &super::DraftError::Record.to_string()
            ))
        );
    })
    .await;
}

/// A submission another request already claimed is never posted twice: until
/// its draft is confirmed the outcome is uncertain, then it is simply done.
#[tokio::test]
async fn a_claimed_submission_is_never_posted_again() {
    store::test_support::with_native_application_fixture(|db, _| async move {
        let fixture = archive_fixture(db).await;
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
        submissions::claim(scope).await.unwrap().unwrap();
        let (server, gmail) = gmail_server("owner@example.test").await;
        assert!(matches!(
            super::create_verified(&fixture.state, scope, target, &gmail).await,
            Err(super::DraftError::Uncertain)
        ));
        submissions::complete(scope, "draft-message").await.unwrap();
        assert!(
            super::create_verified(&fixture.state, scope, target, &gmail)
                .await
                .is_ok()
        );
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    })
    .await;
}

/// The consent answer ends in a saved draft, or in an erased reply and a
/// message; a record failure is never reported as a saved draft.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_returned_consent_saves_one_draft_or_reports_why_it_did_not() {
    use axum::http::header;

    store::test_support::with_native_application_fixture(|db, pg| async move {
        let fixture = archive_fixture(db).await;
        let target = &fixture.target;
        let (server, _) = gmail_server("owner@example.test").await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "synthetic-token", "scope": super::SCOPES.join(" ")
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/drafts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"provider-draft",
                "message":{"id":"draft-message","threadId":"thread","labelIds":["DRAFT"]}
            })))
            .mount(&server)
            .await;
        let root = server.uri();
        let config = move || super::Config {
            client_id: "synthetic-client".into(),
            client_secret: "synthetic".into(),
            redirect_uri: url::Url::parse("https://example.test/callback").unwrap(),
            token_endpoint: format!("{root}/token"),
            gmail_root: root.clone(),
        };
        let consent = {
            let (actor, conversation) = (fixture.owner, target.conversation.id);
            let (message, mailbox) = (target.messages[0].id, target.conversation.mailbox_id);
            let thread = target.thread_id.clone();
            move || super::Consent {
                actor,
                conversation,
                submission: Uuid::now_v7(),
                message,
                mailbox: mailbox.unwrap(),
                thread: thread.clone(),
                nonce: super::random_token_32(),
                verifier: crate::oauth::pkce_verifier(),
                expires: super::now_unix_secs() + 60,
                authenticated_at_micros: 0,
            }
        };
        let code = || Some("synthetic-code".to_string());
        let location = |response: &axum::response::Response| {
            response.headers()[header::LOCATION].to_str().unwrap().to_owned()
        };

        let saved = consent();
        submissions::begin(saved.scope(), "Synthetic reply").await.unwrap();
        let response = super::conclude(&fixture.state, &saved, Some(config()), code()).await;
        assert_eq!(location(&response), super::result_path(saved.scope()));

        // Two answers race for the same reply; the loser reports the winner's result.
        for (sql, refused) in [
            ("UPDATE inbox_draft_submission SET body=NULL", true),
            (
                "UPDATE inbox_draft_submission SET body=NULL, gmail_message_id=COALESCE(gmail_message_id, 'other-draft')",
                false,
            ),
        ] {
            let raced = consent();
            submissions::begin(raced.scope(), "Synthetic reply").await.unwrap();
            let state = fixture.state.clone();
            let config = config();
            let mut run = Some((raced, state, config));
            let outcome = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "WITH pending AS",
                sql,
                &mut |_, _| {
                    let (raced, state, config) = run.take().unwrap();
                    Box::pin(async move {
                        super::create(&state, &raced, &config, "synthetic-code").await.is_err()
                    })
                },
            )
            .await;
            assert_eq!(outcome, refused);
        }

        let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
            let mut state = fixture.state.clone();
            state.application_store = db;
            let (consent, config) = (consent(), config());
            let saved = super::result_path(consent.scope());
            Box::pin(async move {
                if submissions::begin(consent.scope(), "Synthetic reply").await.is_err() {
                    return true;
                }
                let response =
                    super::conclude(&state, &consent, Some(config), Some("synthetic-code".into()))
                        .await;
                location(&response) != saved
            })
        })
        .await;
        assert_eq!(unreported, [""; 0]);

        // An unanswered consent also erases the reply, and says so when it cannot.
        let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
            let mut state = fixture.state.clone();
            state.application_store = db;
            let consent = consent();
            Box::pin(async move {
                let response = super::conclude(&state, &consent, None, None).await;
                !location(&response).contains("not+completed")
                    && !location(&response).contains("not%20completed")
            })
        })
        .await;
        assert_eq!(unreported, [""; 0]);

        // The original changed while Google was asked for consent.
        let edited = consent();
        submissions::begin(edited.scope(), "Synthetic reply").await.unwrap();
        let (_server, gmail) = gmail_server("owner@example.test").await;
        for replacement in ["replaced", "another@example.test"] {
            sqlx::query("UPDATE message SET provider_message_id=$2 WHERE id=$1")
                .bind(edited.message)
                .bind(replacement)
                .execute(pg.pool())
                .await
                .unwrap();
            let refused =
                super::create_verified(&fixture.state, edited.scope(), target, &gmail).await;
            assert!(matches!(refused, Err(super::DraftError::Original)));
        }
    })
    .await;
}
