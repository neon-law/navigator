//! The Forgejo push webhook receiver, driven end to end through the
//! mounted router: verification refuses before any write, journal first
//! and consume second, redeliveries answer from the journal, and the
//! boot-time replay drains exactly what first delivery left behind.
//!
//! The journal is PostgreSQL-backed, so each test owns an isolated
//! database off the CI test container (the house fixture, as in
//! `legal_sandbox_gate.rs`).

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use portal::forgejo_webhook::PushConsumer;
use store::postgres::forgejo_push_webhook_journal::{self, ForgejoPushReceipt, NewPushReceipt};
use tower::ServiceExt;
use uuid::Uuid;

/// The payload Forgejo sends for a jj push of one `push/<change-id>`
/// bookmark, as raw bytes — the exact bytes the HMAC must cover.
fn push_body(ref_name: &str) -> Vec<u8> {
    serde_json::json!({
        "ref": ref_name,
        "before": "0000000000000000000000000000000000000000",
        "after": "9f3ba2c7114e0d5689c0b1a2f4e5d6c7b8a9f0e1",
        "total_commits": 1,
        "repository": { "id": 7, "full_name": "firm-slug/project-code" },
        "pusher": { "login": "tbot" }
    })
    .to_string()
    .into_bytes()
}

std::thread_local! {
    static LOGGED: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Keeps what each thread hands the `log` facade, where `tracing` writes while no subscriber exists.
struct ThreadLog;

impl tracing::log::Log for ThreadLog {
    fn enabled(&self, _: &tracing::log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &tracing::log::Record<'_>) {
        LOGGED.with_borrow_mut(|logged| logged.extend([&record.args().to_string(), "\n"]));
    }

    fn flush(&self) {}
}

/// Start capturing this test's log lines at INFO and above.
fn capture_logs() {
    let _ = tracing::log::set_logger(&ThreadLog);
    tracing::log::set_max_level(tracing::log::LevelFilter::Info);
    LOGGED.take();
}

/// A consumer that records every receipt it is handed and fails its
/// first `failures_left` calls — the script a test gives the pipeline's
/// tail.
struct ScriptedConsumer {
    failures_left: std::sync::Mutex<usize>,
    calls: std::sync::Mutex<Vec<Uuid>>,
}

impl ScriptedConsumer {
    fn with_failures(failures: usize) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            failures_left: std::sync::Mutex::new(failures),
            calls: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<Uuid> {
        self.calls.lock().expect("call log").clone()
    }
}

#[async_trait::async_trait]
impl PushConsumer for ScriptedConsumer {
    async fn consume(&self, receipt: &ForgejoPushReceipt) -> Result<(), String> {
        self.calls.lock().expect("call log").push(receipt.id);
        let mut failures_left = self.failures_left.lock().expect("failures");
        if *failures_left > 0 {
            *failures_left -= 1;
            return Err("slack unavailable (scripted)".into());
        }
        Ok(())
    }
}

const PATH_SECRET: &str = "forgejo-test-secret";

/// A fresh HMAC key for one fixture, generated at runtime — no reusable
/// webhook credential ships in fixtures (the `webhook_auth` tests'
/// discipline).
fn hmac_key() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

/// The isolated Postgres database the receiver's tests read, mirroring
/// the house fixture.
async fn database() -> Option<store::postgres::PostgresDb> {
    use sqlx::postgres::{PgConnectOptions, PgSslMode};
    let port = store::test_support::postgres_test_port();
    let options = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(port)
        .username("postgres")
        .password("synthetic")
        .database(
            &std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into()),
        )
        .ssl_mode(PgSslMode::Disable);
    let admin = sqlx::PgPool::connect_with(options.clone()).await.unwrap();
    let name = format!("forgejo_webhook_{}", Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let pg = store::postgres::PostgresDb::connect(options.database(&name))
        .await
        .unwrap();
    pg.migrate_embedded(None).await.unwrap();
    Some(pg)
}

struct Fixture {
    app: axum::Router,
    pg: store::postgres::PostgresDb,
    consumer: std::sync::Arc<ScriptedConsumer>,
    hmac_key: String,
}

/// A router whose receiver is fully armed: both gates configured, a real
/// journal store, and a scripted consumer.
async fn fixture(failures: usize) -> Option<Fixture> {
    let pg = database().await?;
    let consumer = ScriptedConsumer::with_failures(failures);
    let hmac_key = hmac_key();
    let mut state = portal::test_support::app_state(
        store::application_store::ApplicationStore::uninitialized(),
    )
    .await;
    state.forgejo_webhook_secret = Some(PATH_SECRET.into());
    state.forgejo_webhook_hmac_key = Some(hmac_key.clone());
    state.forgejo_push_store = Some(std::sync::Arc::new(pg.clone()));
    state.forgejo_push_consumer = consumer.clone();
    Some(Fixture {
        app: portal::router(state),
        pg,
        consumer,
        hmac_key,
    })
}

/// POST raw bytes to the receiver with a validly signed body.
async fn post_signed(fixture: &Fixture, body: &[u8]) -> StatusCode {
    let signature = portal::webhook_auth::sign_hmac_sha256_hex(fixture.hmac_key.as_bytes(), body);
    post_with(&fixture.app, body, Some(&signature)).await
}

async fn post_with(app: &axum::Router, body: &[u8], signature: Option<&str>) -> StatusCode {
    let mut request = Request::builder()
        .method("POST")
        .uri(format!("/webhook/forgejo/{PATH_SECRET}"))
        .header("content-type", "application/json");
    if let Some(signature) = signature {
        request = request.header("x-forgejo-signature", signature);
    }
    app.clone()
        .oneshot(request.body(Body::from(body.to_vec())).unwrap())
        .await
        .unwrap()
        .status()
}

/// Every row in the test's journal — the write-refusal assertions count
/// these, not just the re-consumable ones.
async fn journal_row_count(pg: &store::postgres::PostgresDb) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM forgejo_push_webhook_journal")
        .fetch_one(pg.pool())
        .await
        .unwrap()
}

/// The event key the receiver's normalizations derive for `push_body`'s
/// payload — how a test finds the row the handler journaled.
fn event_key_for(body: &[u8]) -> String {
    let payload: serde_json::Value = serde_json::from_slice(body).unwrap();
    let ref_updates = serde_json::json!([{
        "ref": payload["ref"],
        "before": payload["before"],
        "after": payload["after"],
    }]);
    forgejo_push_webhook_journal::push_event_key("firm-slug/project-code", &ref_updates)
}

#[tokio::test]
async fn a_valid_push_delivery_journals_and_consumes() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let body = push_body("refs/heads/push/qvrpxyq");

    let status = post_signed(&fixture, &body).await;

    assert_eq!(status, StatusCode::OK);
    let receipt = forgejo_push_webhook_journal::by_event_key(&fixture.pg, &event_key_for(&body))
        .await
        .unwrap()
        .expect("the verified push is journaled");
    assert_eq!(
        receipt.status,
        forgejo_push_webhook_journal::ReceiptStatus::Delivered,
        "journaled first, then consumed inline"
    );
    assert_eq!(fixture.consumer.calls(), vec![receipt.id]);
}

#[tokio::test]
async fn a_tampered_body_is_refused_before_any_write() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let signed = push_body("refs/heads/push/qvrpxyq");
    let signature =
        portal::webhook_auth::sign_hmac_sha256_hex(fixture.hmac_key.as_bytes(), &signed);
    let tampered = push_body("refs/heads/push/evil999");

    let status = post_with(&fixture.app, &tampered, Some(&signature)).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        journal_row_count(&fixture.pg).await,
        0,
        "a refusal is not an event — nothing is journaled"
    );
    assert!(fixture.consumer.calls().is_empty());
}

#[tokio::test]
async fn a_delivery_without_a_signature_header_is_refused() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let body = push_body("refs/heads/push/qvrpxyq");

    let status = post_with(&fixture.app, &body, None).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(journal_row_count(&fixture.pg).await, 0);
    assert!(fixture.consumer.calls().is_empty());
}

#[tokio::test]
async fn a_delivery_signed_with_the_wrong_key_is_refused() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let body = push_body("refs/heads/push/qvrpxyq");
    let signature = portal::webhook_auth::sign_hmac_sha256_hex(b"not-the-key", &body);

    let status = post_with(&fixture.app, &body, Some(&signature)).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(journal_row_count(&fixture.pg).await, 0);
    assert!(fixture.consumer.calls().is_empty());
}

#[tokio::test]
async fn a_path_secret_mismatch_is_refused() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let body = push_body("refs/heads/push/qvrpxyq");
    let signature = portal::webhook_auth::sign_hmac_sha256_hex(fixture.hmac_key.as_bytes(), &body);

    let status = fixture
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhook/forgejo/not-the-secret")
                .header("content-type", "application/json")
                .header("x-forgejo-signature", signature)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
        .status();

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(journal_row_count(&fixture.pg).await, 0);
    assert!(fixture.consumer.calls().is_empty());
}

#[tokio::test]
async fn a_signed_main_push_reaches_the_consumer_once_after_a_concurrent_attempt() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let body = push_body("refs/heads/main");
    let lock = forgejo_push_webhook_journal::lock_file_delivery(&fixture.pg, &event_key_for(&body))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        post_signed(&fixture, &body).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(fixture.consumer.calls().is_empty());
    lock.rollback().await.unwrap();
    assert_eq!(post_signed(&fixture, &body).await, StatusCode::OK);
    assert_eq!(post_signed(&fixture, &body).await, StatusCode::OK);
    assert_eq!(fixture.consumer.calls().len(), 1);
}

#[tokio::test]
async fn a_push_to_an_ordinary_topic_branch_journals_as_skipped() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let body = push_body("refs/heads/topic");

    let status = post_signed(&fixture, &body).await;

    assert_eq!(status, StatusCode::OK);
    let receipt = forgejo_push_webhook_journal::by_event_key(&fixture.pg, &event_key_for(&body))
        .await
        .unwrap()
        .expect("the verified delivery is journaled even when skipped");
    assert_eq!(
        receipt.status,
        forgejo_push_webhook_journal::ReceiptStatus::Skipped,
        "observable, never analyzed"
    );
    assert!(
        fixture.consumer.calls().is_empty(),
        "a skipped delivery reaches no consumer"
    );
}

#[tokio::test]
async fn a_redelivery_answers_200_and_signals_nothing() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let body = push_body("refs/heads/push/qvrpxyq");
    capture_logs();
    let first = post_signed(&fixture, &body).await;
    let redelivery = post_signed(&fixture, &body).await;
    assert!(LOGGED
        .take()
        .contains("repo=firm-slug/project-code status=\"delivered\""));

    assert_eq!(first, StatusCode::OK);
    assert_eq!(redelivery, StatusCode::OK, "answered from the journal");
    assert_eq!(
        journal_row_count(&fixture.pg).await,
        1,
        "content-based dedup: one row per push event"
    );
    assert_eq!(
        fixture.consumer.calls().len(),
        1,
        "the pipeline is not signaled twice"
    );
}

#[tokio::test]
async fn a_failing_consumption_answers_5xx_and_recovers_at_replay() {
    let Some(fixture) = fixture(1).await else {
        return;
    };
    let body = push_body("refs/heads/push/qvrpxyq");

    let status = post_signed(&fixture, &body).await;

    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "the 5xx is what makes Forgejo redeliver"
    );
    let receipt = forgejo_push_webhook_journal::by_event_key(&fixture.pg, &event_key_for(&body))
        .await
        .unwrap()
        .expect("the receipt was journaled before the failed consumption");
    assert_eq!(
        receipt.status,
        forgejo_push_webhook_journal::ReceiptStatus::Failed
    );
    assert!(
        receipt
            .failure_detail
            .as_deref()
            .is_some_and(|d| d.contains("slack unavailable")),
        "the failure is named on the receipt"
    );

    portal::forgejo_webhook::replay_pending_receipts(&fixture_state(&fixture).await, 100)
        .await
        .unwrap();

    let recovered = forgejo_push_webhook_journal::by_event_key(&fixture.pg, &event_key_for(&body))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        recovered.status,
        forgejo_push_webhook_journal::ReceiptStatus::Delivered,
        "the sweep re-ran the unfinished tail"
    );
    assert_eq!(
        recovered.failure_detail, None,
        "a later successful transition clears the failure"
    );
    assert_eq!(
        fixture.consumer.calls().len(),
        2,
        "exactly two consumption attempts: the failed one and the recovery"
    );
}

/// The handler path consumed the receipt already — rebuild the state the
/// sweep reads. The fixture's consumer Arc is shared, so failure-script
/// changes carry over.
async fn fixture_state(fixture: &Fixture) -> portal::AppState {
    let mut state = portal::test_support::app_state(
        store::application_store::ApplicationStore::uninitialized(),
    )
    .await;
    state.forgejo_push_store = Some(std::sync::Arc::new(fixture.pg.clone()));
    state.forgejo_push_consumer = fixture.consumer.clone();
    state
}

/// A verified receipt that outlived its consumption — the crash between
/// journal and consumption — is recovered by the boot-time sweep exactly
/// once, and a receipt already delivered is left alone.
#[tokio::test]
async fn the_boot_sweep_recovers_a_crashed_delivery_exactly_once() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let body = push_body("refs/heads/push/qvrpxyq");
    let crash = forgejo_push_webhook_journal::journal_verified_push(
        &fixture.pg,
        &NewPushReceipt {
            delivered_at: chrono::Utc::now(),
            repo_full_name: "firm-slug/project-code".into(),
            ref_updates: serde_json::from_slice(
                &serde_json::to_vec(&serde_json::json!([{
                    "ref": "refs/heads/push/qvrpxyq",
                    "before": "0000000000000000000000000000000000000000",
                    "after": "9f3ba2c7114e0d5689c0b1a2f4e5d6c7b8a9f0e1",
                }]))
                .unwrap(),
            )
            .unwrap(),
            payload: String::from_utf8(body.clone()).unwrap(),
        },
    )
    .await
    .unwrap();

    let state = fixture_state(&fixture).await;
    capture_logs();
    portal::forgejo_webhook::replay_pending_receipts(&state, 100)
        .await
        .unwrap();
    portal::forgejo_webhook::replay_pending_receipts(&state, 100)
        .await
        .unwrap();
    assert_eq!(LOGGED.take().matches("count=1 limit=100").count(), 1);

    assert_eq!(
        fixture.consumer.calls(),
        vec![crash.id],
        "recovered exactly once; the second sweep re-runs nothing"
    );
    let receipt = forgejo_push_webhook_journal::by_event_key(&fixture.pg, &crash.event_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.status,
        forgejo_push_webhook_journal::ReceiptStatus::Delivered
    );
}

/// The sweep's work list is `pending` and `failed` — a receipt already
/// `delivered` by first delivery is drained by nothing.
#[tokio::test]
async fn the_boot_sweep_reconsumes_pending_and_failed_but_not_delivered() {
    let Some(fixture) = fixture(1).await else {
        return;
    };
    // Failed: the scripted consumer fails its one call, so consumption
    // records its failure. Posted first — the script spends the failure.
    let failed_body = push_body("refs/heads/push/ccccccc");
    post_signed_with_failures(&fixture, &failed_body).await;
    // Delivered by first delivery, through the handler.
    let delivered_body = push_body("refs/heads/push/aaaaaaa");
    post_signed(&fixture, &delivered_body).await;
    // Pending: journaled, never consumed.
    let pending_body = push_body("refs/heads/push/bbbbbbb");
    let pending = forgejo_push_webhook_journal::journal_verified_push(
        &fixture.pg,
        &NewPushReceipt {
            delivered_at: chrono::Utc::now(),
            repo_full_name: "firm-slug/project-code".into(),
            ref_updates: serde_json::from_slice(
                &serde_json::to_vec(&serde_json::json!([{
                    "ref": "refs/heads/push/bbbbbbb",
                    "before": "0000000000000000000000000000000000000000",
                    "after": "9f3ba2c7114e0d5689c0b1a2f4e5d6c7b8a9f0e1",
                }]))
                .unwrap(),
            )
            .unwrap(),
            payload: String::from_utf8(pending_body.clone()).unwrap(),
        },
    )
    .await
    .unwrap();

    let state = fixture_state(&fixture).await;
    portal::forgejo_webhook::replay_pending_receipts(&state, 100)
        .await
        .unwrap();

    let calls = fixture.consumer.calls();
    let delivered_receipt =
        forgejo_push_webhook_journal::by_event_key(&fixture.pg, &event_key_for(&delivered_body))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|id| **id == delivered_receipt.id)
            .count(),
        1,
        "first delivery's consumption is never re-run"
    );
    assert!(calls.contains(&pending.id), "pending is re-consumed");
    let failed_receipt =
        forgejo_push_webhook_journal::by_event_key(&fixture.pg, &event_key_for(&failed_body))
            .await
            .unwrap()
            .unwrap();
    assert!(calls.contains(&failed_receipt.id), "failed is re-consumed");
    for id in [delivered_receipt.id, pending.id, failed_receipt.id] {
        let receipt = sqlx::query_scalar::<_, String>(
            "SELECT status FROM forgejo_push_webhook_journal WHERE id = $1",
        )
        .bind(id)
        .fetch_one(fixture.pg.pool())
        .await
        .unwrap();
        assert_eq!(receipt, "delivered", "{id} is drained to terminal");
    }
}

/// Post through the handler with a one-failure consumer, for tests that
/// need a `failed` receipt in the journal.
async fn post_signed_with_failures(fixture: &Fixture, body: &[u8]) {
    // The shared fixture consumer was built with failures; this helper
    // is called on fixtures built with exactly one scripted failure.
    let signature = portal::webhook_auth::sign_hmac_sha256_hex(fixture.hmac_key.as_bytes(), body);
    let status = post_with(&fixture.app, body, Some(&signature)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
}

/// A receiver with no HMAC key cannot verify anything, so it refuses
/// every delivery before parsing or journaling the body.
#[tokio::test]
async fn a_receiver_without_an_hmac_key_refuses_before_any_write() {
    let Some(pg) = database().await else { return };
    let mut state = portal::test_support::app_state(
        store::application_store::ApplicationStore::uninitialized(),
    )
    .await;
    state.forgejo_webhook_secret = Some(PATH_SECRET.into());
    state.forgejo_push_store = Some(std::sync::Arc::new(pg.clone()));
    let app = portal::router(state);

    let status = post_with(&app, &push_body("refs/heads/push/qvrpxyq"), None).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(journal_row_count(&pg).await, 0);
}

/// A verified push when no journal store is configured is refused —
/// never consumed without its receipt, so Forgejo redelivers.
#[tokio::test]
async fn a_verified_push_without_a_journal_store_is_refused() {
    let mut state = portal::test_support::app_state(
        store::application_store::ApplicationStore::uninitialized(),
    )
    .await;
    state.forgejo_webhook_secret = Some(PATH_SECRET.into());
    let hmac_key = hmac_key();
    state.forgejo_webhook_hmac_key = Some(hmac_key.clone());
    let app = portal::router(state);
    let body = push_body("refs/heads/push/qvrpxyq");

    let signature = portal::webhook_auth::sign_hmac_sha256_hex(hmac_key.as_bytes(), &body);
    let status = post_with(&app, &body, Some(&signature)).await;

    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "journal-first means no journal, no consumption"
    );
}

#[tokio::test]
async fn only_bounded_authenticated_forgejo_bodies_reach_the_json_parser() {
    use axum::{body::Bytes, extract::Path, extract::State, http::HeaderMap};

    let mut state = portal::test_support::app_state(
        store::application_store::ApplicationStore::uninitialized(),
    )
    .await;
    state.forgejo_webhook_secret = Some(PATH_SECRET.into());
    let key = hmac_key();
    state.forgejo_webhook_hmac_key = Some(key.clone());

    let deliver = |body: Bytes, headers: HeaderMap| {
        portal::forgejo_webhook::webhook(
            State(state.clone()),
            Path(PATH_SECRET.into()),
            headers,
            body,
        )
    };
    let signed_headers = |body: &[u8]| {
        let mut headers = HeaderMap::new();
        let signature = portal::webhook_auth::sign_hmac_sha256_hex(key.as_bytes(), body);
        headers.insert("x-forgejo-signature", signature.parse().unwrap());
        headers
    };

    let malformed = Bytes::from_static(b"{");
    assert!(matches!(
        deliver(malformed.clone(), HeaderMap::new()).await,
        Err(portal::forgejo_webhook::WebhookError::UnauthorizedSignature)
    ));
    assert!(matches!(
        deliver(malformed.clone(), signed_headers(&malformed)).await,
        Err(portal::forgejo_webhook::WebhookError::Malformed(_))
    ));

    // Call the handler directly to exercise its check independently of Axum's limit.
    let mut ping = b"{}".to_vec();
    ping.resize(2 * 1024 * 1024, b' ');
    let at_limit = Bytes::copy_from_slice(&ping);
    assert_eq!(
        deliver(at_limit.clone(), signed_headers(&at_limit))
            .await
            .unwrap(),
        StatusCode::OK
    );

    ping.push(b' ');
    let oversized = Bytes::from(ping);
    assert!(matches!(
        deliver(oversized.clone(), signed_headers(&oversized)).await,
        Err(portal::forgejo_webhook::WebhookError::PayloadTooLarge)
    ));
}

/// Journal one pending receipt for `ref_name` whose stored bytes are
/// `payload`, as a crash between journal and consumption leaves it.
async fn journal_pending(
    pg: &store::postgres::PostgresDb,
    ref_name: &str,
    payload: String,
) -> ForgejoPushReceipt {
    forgejo_push_webhook_journal::journal_verified_push(
        pg,
        &NewPushReceipt {
            delivered_at: chrono::Utc::now(),
            repo_full_name: "firm-slug/project-code".into(),
            ref_updates: serde_json::json!([{
                "ref": ref_name,
                "before": "0000000000000000000000000000000000000000",
                "after": "9f3ba2c7114e0d5689c0b1a2f4e5d6c7b8a9f0e1",
            }]),
            payload,
        },
    )
    .await
    .unwrap()
}

/// The sweep re-classifies each receipt from its stored bytes: bytes that
/// no longer parse and a tail that fails are named on the receipt, and a
/// delivery that names no push ref is skipped without reaching the tail.
#[tokio::test]
async fn the_boot_sweep_names_what_it_cannot_recover_and_skips_what_is_not_a_push() {
    let Some(fixture) = fixture(1).await else {
        return;
    };
    let unreadable =
        journal_pending(&fixture.pg, "refs/heads/push/aaaaaaa", "not json".into()).await;
    let topic_body = String::from_utf8(push_body("refs/heads/topic")).unwrap();
    let topic = journal_pending(&fixture.pg, "refs/heads/topic", topic_body).await;
    let pushed = String::from_utf8(push_body("refs/heads/push/bbbbbbb")).unwrap();
    let failing = journal_pending(&fixture.pg, "refs/heads/push/bbbbbbb", pushed).await;

    portal::forgejo_webhook::replay_pending_receipts(&fixture_state(&fixture).await, 100)
        .await
        .unwrap();

    let read = |key: String| {
        let pg = fixture.pg.clone();
        async move {
            forgejo_push_webhook_journal::by_event_key(&pg, &key)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let unreadable = read(unreadable.event_key).await;
    assert_eq!(
        unreadable.status,
        forgejo_push_webhook_journal::ReceiptStatus::Failed
    );
    assert!(unreadable
        .failure_detail
        .is_some_and(|detail| detail.contains("stored payload no longer parses")));
    assert_eq!(
        read(topic.event_key).await.status,
        forgejo_push_webhook_journal::ReceiptStatus::Skipped
    );
    let failed = read(failing.event_key).await;
    assert_eq!(
        failed.status,
        forgejo_push_webhook_journal::ReceiptStatus::Failed
    );
    assert!(failed
        .failure_detail
        .is_some_and(|detail| detail.contains("slack unavailable")));
    assert_eq!(fixture.consumer.calls(), vec![failing.id]);
}

/// A receiver with no path secret accepts any path token once the body's
/// signature verifies, and the default tail delivers the receipt.
#[tokio::test]
async fn a_receiver_without_a_path_secret_verifies_the_signature_alone() {
    let Some(pg) = database().await else { return };
    let mut state = portal::test_support::app_state(
        store::application_store::ApplicationStore::uninitialized(),
    )
    .await;
    let hmac_key = hmac_key();
    state.forgejo_webhook_hmac_key = Some(hmac_key.clone());
    state.forgejo_push_store = Some(std::sync::Arc::new(pg.clone()));
    let app = portal::router(state);
    let body = push_body("refs/heads/push/qvrpxyq");

    let signature = portal::webhook_auth::sign_hmac_sha256_hex(hmac_key.as_bytes(), &body);
    let status = post_with(&app, &body, Some(&signature)).await;

    assert_eq!(status, StatusCode::OK);
    let receipt = forgejo_push_webhook_journal::by_event_key(&pg, &event_key_for(&body))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.status,
        forgejo_push_webhook_journal::ReceiptStatus::Delivered
    );
}

/// A deployment without a journal store has nothing to sweep.
#[tokio::test]
async fn the_boot_sweep_without_a_journal_store_does_nothing() {
    let state = portal::test_support::app_state(
        store::application_store::ApplicationStore::uninitialized(),
    )
    .await;
    assert!(
        portal::forgejo_webhook::replay_pending_receipts(&state, 100)
            .await
            .is_ok()
    );
}

/// A journal that cannot be written refuses the delivery so Forgejo keeps
/// it, and one that fails later never reports the push as handled.
#[tokio::test]
async fn a_failing_journal_never_acknowledges_a_delivery() {
    use store::test_support::{accept_writes, hide_table, refuse_writes, restore_table};
    const JOURNAL: &str = "forgejo_push_webhook_journal";
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let push = push_body("refs/heads/push/ccccccc");
    refuse_writes(&fixture.pg, JOURNAL).await;
    assert_eq!(
        post_signed(&fixture, &push).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    accept_writes(&fixture.pg, JOURNAL).await;
    assert_eq!(journal_row_count(&fixture.pg).await, 0);
    assert!(fixture.consumer.calls().is_empty());

    hide_table(&fixture.pg, JOURNAL).await;
    let swept =
        portal::forgejo_webhook::replay_pending_receipts(&fixture_state(&fixture).await, 100).await;
    restore_table(&fixture.pg, JOURNAL).await;
    assert!(swept.is_err());
    assert_eq!(post_signed(&fixture, &push).await, StatusCode::OK);
    assert_eq!(fixture.consumer.calls().len(), 1);
}

/// Every journal statement a delivery needs is reported when it fails, so
/// Forgejo keeps the push, and a delivery another worker finished is not
/// consumed twice.
#[tokio::test]
async fn a_lost_journal_statement_is_reported_and_a_finished_delivery_is_not_repeated() {
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let state = portal::test_support::app_state(
        store::application_store::ApplicationStore::uninitialized(),
    )
    .await;
    let deliver = |pg: store::postgres::PostgresDb, ref_name: &str| {
        let mut body: serde_json::Value = serde_json::from_slice(&push_body(ref_name)).unwrap();
        let after = format!("{}00000000", Uuid::new_v4().simple());
        body["after"] = after.into();
        let body = body.to_string().into_bytes();
        let mut state = state.clone();
        state.forgejo_webhook_secret = Some(PATH_SECRET.into());
        state.forgejo_webhook_hmac_key = Some(fixture.hmac_key.clone());
        state.forgejo_push_store = Some(std::sync::Arc::new(pg));
        state.forgejo_push_consumer = fixture.consumer.clone();
        let signature =
            portal::webhook_auth::sign_hmac_sha256_hex(fixture.hmac_key.as_bytes(), &body);
        let app = portal::router(state);
        Box::pin(async move { post_with(&app, &body, Some(&signature)).await })
    };
    for ref_name in ["refs/heads/main", "refs/heads/topic"] {
        let mut unreported =
            store::faulty_postgres::unreported_failures(&fixture.pg, &mut |_, pg| {
                let answer = deliver(pg, ref_name);
                Box::pin(async move { answer.await == StatusCode::INTERNAL_SERVER_ERROR })
            })
            .await;
        // The page Brand lookup admits its database first and falls back when it cannot.
        unreported.retain(|sql| {
            ![
                "database_origin",
                "database_recovery",
                "mirror_backfill_run",
            ]
            .iter()
            .any(|admission| sql.contains(admission))
        });
        assert_eq!(unreported, [""; 0]);
    }

    let consumed = fixture.consumer.calls().len();
    let refused = store::faulty_postgres::refused_after_interleaving(
        &fixture.pg,
        "pg_try_advisory_xact_lock",
        "UPDATE forgejo_push_webhook_journal SET status='delivered'",
        &mut |_, pg| {
            let answer = deliver(pg, "refs/heads/main");
            Box::pin(async move { answer.await != StatusCode::OK })
        },
    )
    .await;
    assert!(!refused);
    assert_eq!(fixture.consumer.calls().len(), consumed);
}

/// A sweep that cannot record what became of a receipt leaves it for the next one.
#[tokio::test]
async fn a_sweep_that_cannot_record_an_outcome_leaves_the_receipt_for_the_next() {
    use store::test_support::{accept_writes, refuse_writes};
    const JOURNAL: &str = "forgejo_push_webhook_journal";
    let Some(fixture) = fixture(0).await else {
        return;
    };
    let unreadable = journal_pending(&fixture.pg, "refs/heads/push/aaa", "not json".into()).await;
    let topic_body = String::from_utf8(push_body("refs/heads/topic")).unwrap();
    let topic = journal_pending(&fixture.pg, "refs/heads/topic", topic_body).await;
    let state = fixture_state(&fixture).await;
    refuse_writes(&fixture.pg, JOURNAL).await;
    portal::forgejo_webhook::replay_pending_receipts(&state, 100)
        .await
        .unwrap();
    accept_writes(&fixture.pg, JOURNAL).await;
    let waiting = forgejo_push_webhook_journal::reconsumable_receipts(&fixture.pg, 100)
        .await
        .unwrap();
    let waiting: Vec<_> = waiting.into_iter().map(|receipt| receipt.id).collect();
    assert_eq!(waiting, [unreadable.id, topic.id]);
}
