#![allow(clippy::doc_markdown)]
//! End-to-end integration test for the closed signature loop, driven
//! through the **real** `DocuSignSignatureProvider` against a mocked
//! DocuSign HTTP endpoint (wiremock).
//!
//! The loop:
//!   1. Walk the retainer questionnaire to the end. The post-intake
//!      workflow renders the PDF and calls `send_for_signature` on the
//!      real DocuSign provider, which POSTs an envelope-create to the
//!      mocked endpoint and gets back `envelopeId`.
//!   2. That envelope id is persisted on the notation
//!      (`signature_request_id`) — the correlation the webhook needs.
//!   3. The provider's completion callback is POSTed to
//!      `/webhook/esignature/:secret` with a valid HMAC over the raw
//!      body; the notation reaches END.
//!
//! Proves the whole loop including the correlation: the envelope id the
//! provider returned is the one the webhook resolves back to a notation.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use portal::signature::{
    DocuSignSignatureProvider, FakeSignatureProvider, SignatureProvider, SignatureRequestId,
};
use portal::webhook_auth::sign_hmac_sha256_b64;
use portal::AppState;
use store::application_store::ApplicationStore;
use store::seed;
use store::test_support::with_postgres;
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use workflows::{InMemoryRuntime, MachineKind, StateMachineRuntime};

/// Production serves `/app` here whatever Brand the Project wears.
const WORKSPACE_HOST: &str = "www.guiebshook.com";
const TEMPLATE_CODE: &str = "onboarding__letter";
const DECLARATION_COURT: &str = "Superior Court of Washington";
const HMAC_KEY: &str = "loop-test-hmac-key";
const ENVELOPE_ID: &str = "ca01e447-9c64-46f2-99d7-173b9cb6d460";
const ACCOUNT_ID: &str = "4f98c4d7-b99e-46d5-b9b8-104a6296d3c1";

fn completion_body() -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "event": "envelope-completed",
        "data": {
            "envelopeId": ENVELOPE_ID,
            "envelopeSummary": { "status": "completed" },
        },
    }))
    .unwrap()
}

fn urlencoding(s: &str) -> String {
    s.replace(' ', "%20").replace('@', "%40")
}

async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// One retainer driven to `sent_for_signature__pending` through the real
/// `DocuSignSignatureProvider` against mocked endpoints — the harness
/// every journal/recovery test shares. `replay_state` is a clone of the
/// app state taken before the router consumed the original: the boot-time
/// replay sweep's handle.
struct SentLoop {
    app: axum::Router,
    replay_state: AppState,
    application_store: ApplicationStore,
    storage: Arc<dyn cloud::StorageService>,
    nid: uuid::Uuid,
    docusign: MockServer,
    runtime: Arc<InMemoryRuntime>,
    _storage_directory: tempfile::TempDir,
}

async fn sent_loop() -> SentLoop {
    signature_loop(None, false).await
}

#[allow(clippy::too_many_lines)]
async fn signature_loop(fake: Option<Arc<FakeSignatureProvider>>, declaration: bool) -> SentLoop {
    // Exercise the real provider's draft, status read and dispatch calls.
    let docusign = MockServer::start().await;
    let calls = |real| if fake.is_none() { real } else { 0 };
    let read_calls = |retainer| -> wiremock::Times {
        if declaration && fake.is_none() {
            (1..).into()
        } else {
            calls(retainer).into()
        }
    };
    let envelope_path = format!("/v2.1/accounts/{ACCOUNT_ID}/envelopes/{ENVELOPE_ID}");
    let draft = serde_json::json!({
        "envelopeId": ENVELOPE_ID,
        "status": "created",
        "emailSubject": "Onboarding retainer for signature",
        "emailBlurb": "Please sign the onboarding retainer in order for us to represent you.",
    });
    Mock::given(method("POST"))
        .and(path(format!("/v2.1/accounts/{ACCOUNT_ID}/envelopes")))
        .and(wiremock::matchers::body_string_contains(
            r#""status":"created""#,
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(&draft))
        .expect(calls(1))
        .mount(&docusign)
        .await;
    // Dispatch rechecks the client's address using the saved envelope and its recipients.
    Mock::given(method("GET"))
        .and(path(envelope_path.clone()))
        .respond_with(ResponseTemplate::new(200).set_body_json(draft))
        .expect(read_calls(5))
        .mount(&docusign)
        .await;
    let mut signers = vec![serde_json::json!({
        "recipientId": "1", "routingOrder": "1", "name": "Libra", "email": "libra@example.com", "status": "created"
    })];
    if !declaration {
        signers.push(serde_json::json!({
            "recipientId": "2", "routingOrder": "2", "name": "Signer", "email": "signer@example.com", "status": "created"
        }));
    }
    Mock::given(method("GET"))
        .and(path(format!("{envelope_path}/recipients")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"signers": signers})),
        )
        .expect(read_calls(4))
        .mount(&docusign)
        .await;
    Mock::given(method("PUT"))
        .and(path(envelope_path))
        .and(wiremock::matchers::body_json(
            serde_json::json!({"status": "sent"}),
        ))
        .respond_with(ResponseTemplate::new(200))
        .expect(calls(1))
        .mount(&docusign)
        .await;
    let sender_url = "https://example.com/draft-review";
    Mock::given(method("POST"))
        .and(path(format!(
            "/v2.1/accounts/{ACCOUNT_ID}/envelopes/{ENVELOPE_ID}/views/sender"
        )))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(serde_json::json!({"url": sender_url})),
        )
        .expect(calls(1))
        .mount(&docusign)
        .await;
    // The completion webhook downloads the signed PDF + Certificate of
    // Completion to archive them.
    Mock::given(method("GET"))
        .and(path(format!(
            "/v2.1/accounts/{ACCOUNT_ID}/envelopes/{ENVELOPE_ID}/documents/combined"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"%PDF-signed-retainer".to_vec()))
        .mount(&docusign)
        .await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/v2.1/accounts/{ACCOUNT_ID}/envelopes/{ENVELOPE_ID}/documents/certificate"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"%PDF-certificate".to_vec()))
        .mount(&docusign)
        .await;

    let application_store = ApplicationStore::uninitialized();
    let storage_directory = tempfile::tempdir().unwrap();
    // `generate_pdf__retainer_pdf` is worker-dispatched and web reads
    // the template body + rendered PDF back from storage, so seed and
    // AppState share one storage handle.
    let storage: Arc<dyn cloud::StorageService> = Arc::new(
        cloud::FsStorage::new(storage_directory.path().to_path_buf())
            .await
            .unwrap(),
    );
    seed::seed_canonical(&application_store, &storage)
        .await
        .unwrap();
    // Hold a handle so tests can assert the archived documents after the
    // shared `storage` is moved into AppState below.
    let storage_handle = storage.clone();
    let libra = store::persons::create(
        &application_store,
        &store::persons::NewPerson::new("Libra", "libra@example.com"),
    )
    .await
    .unwrap();
    let brand = if fake.is_some() || declaration {
        views::brand::BrandKey::Vesta
    } else {
        views::brand::BrandKey::Neon
    };
    let firm_id = if fake.is_some() || declaration {
        store::brands::find_by_key(&application_store, brand.as_str())
            .await
            .unwrap()
            .unwrap()
            .firm_id
    } else {
        None
    };
    let proj = store::projects::create(
        &application_store,
        &store::projects::NewProject {
            code: format!("libra-retainer-{}", Uuid::now_v7()),
            name: "Libra retainer".into(),
            status: "open".into(),
            brand: brand.as_str().into(),
            firm_id,
            entity_id: store::test_support::seed_entity(&application_store).await,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let tmpl = if declaration {
        let caption = serde_json::from_value(serde_json::json!({
            "court": [DECLARATION_COURT, "Benton County"],
            "parties": [
                {"name": "Libra", "role": "Petitioner"},
                {"name": "Synthetic Respondent", "role": "Respondent"}
            ],
            "counsel": {
                "name": "Synthetic Counsel", "bar_jurisdiction": "WA", "bar_number": "12345",
                "firm": "Synthetic Firm", "address": ["1 Example Way"],
                "telephone": "555-0100", "email": "lawyer@example.test", "appears_for": "Petitioner"
            }
        }))
        .unwrap();
        store::matter_captions::replace_for_project(&application_store, proj.id, Some(&caption))
            .await
            .unwrap();
        let draft = include_str!(
            "../../cli/tests/fixtures/synthetic_washington_matter/templates/declaration.md"
        );
        store::template_source::persist_contents(
            &application_store,
            &storage,
            proj.id,
            "declaration",
            draft.into(),
            "a".repeat(40),
        )
        .await
        .unwrap()
        .template
    } else {
        store::templates::resolve(&application_store, None, TEMPLATE_CODE)
            .await
            .unwrap()
            .expect("seed inserts onboarding__letter")
    };
    // The browser and CLI act as the same participating lawyer.
    let lawyer = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role(
            "Synthetic Lawyer",
            "signature-lawyer@example.test",
            store::persons::Role::Lawyer,
        ),
    )
    .await
    .unwrap()
    .id;
    store::projects::add_participation(&application_store, proj.id, lawyer, "lawyer")
        .await
        .unwrap();
    store::projects::add_participation(&application_store, proj.id, libra.id, "client")
        .await
        .unwrap();
    let lawyer_bearer =
        portal::test_support::bearer_header_with_person(store::persons::Role::Lawyer, lawyer);
    let snapshot = workflows::notation_session::questionnaire_snapshot_for_template(
        &application_store,
        Some(&storage),
        &tmpl,
    )
    .await
    .unwrap();
    let nid = store::notations::create(
        &application_store,
        &store::notations::NewNotation::new(tmpl.id, libra.id, proj.id, "BEGIN")
            .with_questionnaire_snapshot(snapshot)
            .with_delivery(store::notations::DELIVERY_EMAILED),
    )
    .await
    .unwrap()
    .id;

    let runtime = Arc::new(InMemoryRuntime::new());
    let provider = DocuSignSignatureProvider::new(
        docusign.uri(),
        ACCOUNT_ID,
        "TOKEN",
        "signer@example.com",
        "Signer",
    );
    // The workflow timeline runs through `DispatchingRuntime` (renders +
    // persists the retainer PDF); web reads it back for the signature
    // send — all against the shared `storage` created above.
    let email: Arc<dyn portal::email::EmailService> =
        Arc::new(portal::email::CapturingEmail::new());
    let workflow_runtime: Arc<dyn StateMachineRuntime> = Arc::new(
        workflows::DispatchingRuntime::new(runtime.clone(), email.clone(), storage.clone()),
    );
    let signature_provider: Arc<dyn SignatureProvider> = match fake.as_ref() {
        Some(fake) => fake.clone(),
        None => Arc::new(provider),
    };
    let state = AppState {
        storage: storage.clone(),
        workflow_runtime,
        questionnaire_runtime: runtime.clone(),
        signature_provider,
        fake_signature_dir: fake.as_ref().map(|fake| fake.root().to_owned()),
        esignature_hmac_key: Some(HMAC_KEY.to_string()),
        email,
        ..portal::test_support::app_state(application_store.clone()).await
    };
    let replay_state = state.clone();
    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));

    // 2. Walk the full questionnaire — the final POST drives the
    //    workflow through the real provider's send_for_signature.
    let libra_id = libra.id.to_string();
    let retainer_answers = [
        ("value", "Libra Holdings LLC"),
        ("value", "500 Innovation Way Reno NV 89501"),
        ("id", libra_id.as_str()),
        ("value", "Firm Principal"),
        ("value", "Estate plan"),
        ("value", "2026-09-01"),
        ("value", "Draft and file the matter documents."),
        ("value", "nevada"),
    ];
    let declaration_answers = [("id", libra_id.as_str())];
    let answers = if declaration {
        declaration_answers.as_slice()
    } else {
        retainer_answers.as_slice()
    };
    for &(field, value) in answers {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/app/lawyer/notations/{nid}/step"))
                    .header("authorization", &lawyer_bearer)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("{field}={}", urlencoding(value))))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            resp.status() == StatusCode::OK || resp.status() == StatusCode::SEE_OTHER,
            "walk step status {value}: {}",
            resp.status()
        );
    }

    // The generic retainer leaves its fee terms to the custom-clause slot,
    // and dispatch refuses an engagement agreement whose slot is empty
    // (NRPC 1.5(b), Cal. B&P § 6148). Write the clause the lawyer would.
    if !declaration {
        store::notation_clauses::append(
            &application_store,
            nid,
            "**Fees.** Billed at $400 per hour; expenses passed through at cost.",
            None,
        )
        .await
        .unwrap();
    }

    if declaration {
        let reviewed = store::notations::find_by_id(&application_store, nid)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reviewed.state, "lawyer_review");
        assert!(docusign.received_requests().await.unwrap().is_empty());
    }

    // The review is routed to the lawyer whose session moved the Notation
    // into review, and the run page draws this Notation's own workflow with
    // that state current and its next action offered on it.
    let status = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/app/lawyer/notations/{nid}/review?format=json"))
                .header("authorization", &lawyer_bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status.status(), StatusCode::OK);
    let status: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(status.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status["state"], "lawyer_review");
    assert_eq!(status["reviewer"]["email"], "signature-lawyer@example.test");
    let run = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/app/lawyer/notations/{nid}/run"))
                .header("authorization", &lawyer_bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(run.status() != StatusCode::NOT_FOUND && run.status() != StatusCode::FORBIDDEN);
    let run = String::from_utf8(
        axum::body::to_bytes(run.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    let workflow = workflows::workflow_spec_from_template(
        &store::templates::body(&application_store, &storage, &tmpl)
            .await
            .unwrap(),
    )
    .or_else(|_| {
        workflows::workflow_spec_from_yaml(workflows::catalog_spec_yaml(&tmpl.code).unwrap())
    })
    .unwrap();
    for state in workflow.states.keys() {
        assert!(
            run.contains(state.as_str()),
            "{} missing from the run",
            state.as_str()
        );
    }
    assert_eq!(run.matches("notation-workflow__node--current").count(), 1);
    assert!(run.contains(&format!("href=\"/app/projects/{}\"", proj.code)));
    assert!(run.contains("Synthetic Lawyer"));
    assert!(run.contains(&format!(
        "action=\"/app/lawyer/notations/{nid}/approve-send\""
    )));

    // The client's final answer parks at `lawyer_review` — no render on the
    // completion request. Lawyer then approves (renders + persists the PDF at
    // `generate_pdf__*`) and sends (creates the real provider's envelope).
    for action in ["approve-send", "send"] {
        if fake.is_some() && action == "send" {
            break;
        }
        let before_declaration_send = if declaration && action == "send" {
            Some(docusign.received_requests().await.unwrap().len())
        } else {
            None
        };
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/app/lawyer/notations/{nid}/{action}"))
                    .header("authorization", &lawyer_bearer)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // Both actions are post/redirect/get onto the review screen since it
        // moved to Dioxus: a refresh after dispatching an envelope re-reads
        // the screen instead of re-posting the send.
        assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{action} status");
        assert_eq!(
            resp.headers().get("location").and_then(|v| v.to_str().ok()),
            Some(format!("/app/lawyer/notations/{nid}/review").as_str()),
            "{action} redirect target",
        );
        if let Some(before_send) = before_declaration_send {
            assert_declaration_recipient_checked_before_send(&docusign, before_send).await;
        }
        if action == "approve-send" && !declaration {
            // The approval records the letterhead it rendered on, and a
            // render on another Brand's letterhead is refused at prepare.
            let rendered = store::notations::find_by_id(&application_store, nid)
                .await
                .unwrap()
                .unwrap()
                .rendered_brand_key
                .expect("a letter records its letterhead Brand");
            assert_eq!(rendered, views::brand::letterhead_brand_key(brand.as_str()));
            store::notations::record_render(&application_store, nid, Some("other-brand"), None)
                .await
                .unwrap();
            let refused = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/app/api/notations/{nid}/signature"))
                        .header("authorization", &lawyer_bearer)
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"prepare":true}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(refused.status(), StatusCode::CONFLICT);
            assert!(body_string(refused).await.contains("render_stale"));
            // Re-rendering the stale render supersedes this attempt and opens
            // the next on the same Draft, keeping this one in the history.
            let rerender = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/app/lawyer/notations/{nid}/rerender"))
                        .header("authorization", &lawyer_bearer)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = rerender.status();
            let location = rerender
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            assert_eq!(
                status,
                StatusCode::SEE_OTHER,
                "{}",
                body_string(rerender).await
            );
            let next: Uuid = location
                .as_deref()
                .and_then(|location| location.strip_prefix("/app/lawyer/notations/"))
                .and_then(|rest| rest.strip_suffix("/run"))
                .and_then(|id| id.parse().ok())
                .expect("the re-render lands on the next attempt's run");
            assert_ne!(next, nid);
            let superseded = store::notations::find_by_id(&application_store, nid)
                .await
                .unwrap()
                .unwrap();
            assert!(superseded.superseded_at.is_some());
            let attempt = store::notations::find_by_id(&application_store, next)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(attempt.template_id, superseded.template_id);
            assert_eq!(attempt.person_id, superseded.person_id);
            assert!(attempt.superseded_at.is_none());
            // The replaced attempt can no longer go out for signature.
            let refusal = webapp::lawyer_project_notations::notation_render_staleness(
                &application_store,
                &superseded,
            )
            .await
            .unwrap()
            .expect("a replaced attempt is stale");
            assert!(refusal.to_string().contains(&next.to_string()), "{refusal}");
            let history = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/app/lawyer/notations/{next}/run"))
                        .header("authorization", &lawyer_bearer)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let history = body_string(history).await;
            assert!(history.contains(&format!("href=\"/app/lawyer/notations/{nid}/run\"")));
            assert!(history.contains("cancelled"));
            // The rest of this loop drives the first attempt.
            store::notations::supersede(&application_store, next)
                .await
                .unwrap();
            store::notations::reinstate(&application_store, nid)
                .await
                .unwrap();
            store::notations::record_render(&application_store, nid, Some(&rendered), None)
                .await
                .unwrap();
        }
        if action == "approve-send" && !declaration {
            let requests_before = docusign.received_requests().await.unwrap().len();
            let pdf = storage
                .get(&store::notations::document_pdf_storage_key(nid))
                .await
                .unwrap()
                .bytes;
            let digest = store::documents::sha256_hex(&pdf);
            let document_href = format!("/app/lawyer/notations/{nid}/documents/document");
            let pinned_href = format!("{document_href}?sha256={digest}");
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let browser_get = |uri: &str| {
                Request::builder()
                    .uri(uri)
                    .header("host", WORKSPACE_HOST)
                    .header("authorization", &lawyer_bearer)
                    .extension(pg.clone())
                    .body(Body::empty())
                    .unwrap()
            };
            let run = app
                .clone()
                .oneshot(browser_get(&format!("/app/lawyer/notations/{nid}/run")))
                .await
                .unwrap();
            assert_eq!(run.status(), StatusCode::OK);
            let run_html = body_string(run).await;
            assert!(run_html.contains(&format!(
                "href=\"/app/lawyer/notations/{nid}/review#signature-placements\""
            )));
            assert!(!run_html.contains(&format!("action=\"/app/lawyer/notations/{nid}/send\"")));

            let review = app
                .clone()
                .oneshot(browser_get(&format!("/app/lawyer/notations/{nid}/review")))
                .await
                .unwrap();
            assert!(!matches!(
                review.status(),
                StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
            ));
            let html = scraper::Html::parse_document(&body_string(review).await);
            let section =
                scraper::Selector::parse("section[aria-labelledby=signature-placements]").unwrap();
            let section = html.select(&section).next().expect("placement table");
            let links = scraper::Selector::parse("a[href]").unwrap();
            assert!(section
                .select(&links)
                .any(|link| link.value().attr("href") == Some(pinned_href.as_str())));
            assert!(section
                .select(&links)
                .any(|link| link.value().attr("href") == Some("#signature-send")));
            let rows = scraper::Selector::parse("tbody tr").unwrap();
            let field_columns = scraper::Selector::parse("td").unwrap();
            let rendered: Vec<Vec<String>> = section
                .select(&rows)
                .map(|row| {
                    row.select(&field_columns)
                        .map(|cell| cell.text().collect())
                        .collect()
                })
                .collect();
            let fields = pdf::signing::measure(&pdf).unwrap().fields;
            assert_eq!(fields.len(), 4);
            let expected: Vec<_> = fields
                .into_iter()
                .map(|field| {
                    vec![
                        field.role,
                        field.field,
                        field.page.to_string(),
                        format!("{:.2}", field.x),
                        format!("{:.2}", field.y),
                    ]
                })
                .collect();
            assert_eq!(rendered, expected);
            let download = app
                .clone()
                .oneshot(browser_get(&pinned_href))
                .await
                .unwrap();
            assert_eq!(download.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(download.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(bytes, pdf);
            let mismatched = app
                .clone()
                .oneshot(browser_get(&format!(
                    "{document_href}?sha256={}",
                    "0".repeat(64)
                )))
                .await
                .unwrap();
            assert_eq!(mismatched.status(), StatusCode::CONFLICT);
            assert_eq!(
                docusign.received_requests().await.unwrap().len(),
                requests_before
            );
        }

        if action == "approve-send" {
            let mut request_id = String::new();
            // The CLI prepares and reopens one provider draft before the lawyer sends it.
            for _ in 0..2 {
                let prepared = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri(format!("/app/api/notations/{nid}/signature"))
                            .header("authorization", &lawyer_bearer)
                            .header("content-type", "application/json")
                            .body(Body::from(r#"{"prepare":true}"#))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                let status = prepared.status();
                let body = body_string(prepared).await;
                assert_eq!(status, StatusCode::OK, "{body}");
                let result: serde_json::Value = serde_json::from_str(&body).unwrap();
                let id = result["signature_request_id"].as_str().unwrap();
                if request_id.is_empty() {
                    request_id.push_str(id);
                }
                assert_eq!(id, request_id);
                assert!(result["state"]
                    .as_str()
                    .unwrap()
                    .starts_with("generate_pdf"));
            }
            let review = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/app/lawyer/notations/{nid}/sender-view"))
                        .header("host", WORKSPACE_HOST)
                        .header("authorization", &lawyer_bearer)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert!(review.status().is_redirection());
            let mut return_url = if fake.is_some() {
                let location =
                    url::Url::parse(review.headers()["location"].to_str().unwrap()).unwrap();
                let sender = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri(location.path())
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(sender.status(), StatusCode::OK);
                let body = body_string(sender).await;
                let html = scraper::Html::parse_document(&body);
                let selector = scraper::Selector::parse("a").unwrap();
                let href = html
                    .select(&selector)
                    .filter_map(|link| link.attr("href"))
                    .find(|href| href.contains("?returned=1"))
                    .unwrap();
                url::Url::parse(href).unwrap()
            } else {
                assert_eq!(request_id, ENVELOPE_ID);
                assert_eq!(review.headers()["location"], sender_url);
                let requests = docusign.received_requests().await.unwrap();
                assert!(requests
                    .iter()
                    .all(|request| request.method.as_str() != "PUT"));
                let sender = requests
                    .iter()
                    .find(|request| request.url.path().ends_with("/views/sender"))
                    .unwrap();
                let payload: serde_json::Value = serde_json::from_slice(&sender.body).unwrap();
                url::Url::parse(payload["returnUrl"].as_str().unwrap()).unwrap()
            };
            assert_eq!(return_url.host_str(), Some(WORKSPACE_HOST));
            return_url.query_pairs_mut().append_pair("event", "send");
            let return_request = || {
                Request::builder()
                    .uri(&return_url[url::Position::BeforePath..])
                    .header("host", WORKSPACE_HOST)
                    .header("authorization", &lawyer_bearer)
                    .body(Body::empty())
                    .unwrap()
            };
            let returned = app.clone().oneshot(return_request()).await.unwrap();
            assert_eq!(returned.status(), StatusCode::OK);
            assert!(body_string(returned).await.contains("Draft: not sent"));

            if let Some(fake) = fake.as_ref() {
                fake.dispatch_prepared(&SignatureRequestId(request_id.clone()))
                    .await
                    .unwrap();
                for _ in 0..2 {
                    let returned = app.clone().oneshot(return_request()).await.unwrap();
                    assert_eq!(returned.status(), StatusCode::OK);
                    let html = body_string(returned).await;
                    assert!(html.contains("Sent at"));
                    assert!(html.contains("Libra &lt;libra@example.com&gt;"));
                }
                let status = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri(format!("/app/api/notations/{nid}/signature"))
                            .header("host", WORKSPACE_HOST)
                            .header("authorization", &lawyer_bearer)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(status.status(), StatusCode::OK);
                let response: serde_json::Value =
                    serde_json::from_str(&body_string(status).await).unwrap();
                assert_eq!(response["state"], "sent");
                assert_eq!(response["signature_request_id"], request_id);
            }
        }
    }

    // The real provider returned ENVELOPE_ID and it was persisted.
    let row = store::notations::find_by_id(&application_store, nid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "sent_for_signature__pending");
    if fake.is_none() {
        assert_eq!(
            store::signatures::request_id_for_notation(&application_store, nid)
                .await
                .unwrap()
                .as_deref(),
            Some(ENVELOPE_ID)
        );
    }

    SentLoop {
        app,
        replay_state,
        application_store,
        storage: storage_handle,
        nid,
        docusign,
        runtime,
        _storage_directory: storage_directory,
    }
}

#[tokio::test]
async fn sender_return_tracks_a_draft_and_a_send_on_the_project_brand() {
    with_postgres(async {
        let directory = tempfile::tempdir().unwrap();
        let fake = Arc::new(
            FakeSignatureProvider::new_in(directory.path())
                .with_signing_base_url("http://127.0.0.1:3001/fake-signature".into()),
        );
        signature_loop(Some(fake), false).await;
    })
    .await;
}

#[tokio::test]
async fn full_signature_loop_reaches_end_through_real_provider_and_webhook() {
    with_postgres(check_signature_loop_reaches_end_through_real_provider_and_webhook()).await;
}

#[allow(clippy::too_many_lines)]
async fn check_signature_loop_reaches_end_through_real_provider_and_webhook() {
    let SentLoop {
        app,
        application_store,
        storage: storage_handle,
        nid,
        docusign,
        runtime,
        _storage_directory,
        ..
    } = sent_loop().await;

    let signers =
        store::signatures::seal::read(storage_handle.as_ref(), nid, ENVELOPE_ID.parse().unwrap())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(signers.account, ACCOUNT_ID.parse::<Uuid>().unwrap());
    assert_eq!(
        signers
            .signers
            .iter()
            .map(|signer| (signer.role.as_str(), signer.mailbox.as_str()))
            .collect::<Vec<_>>(),
        [
            ("client", "libra@example.com"),
            ("firm", "signer@example.com")
        ]
    );

    // End-to-end anchor proof: the retainer template's signature blocks
    // travelled template -> Typst -> rendered PDF -> DocuSign envelope.
    // The captured POST body carries the client and firm anchor strings.
    let envelope_post = docusign
        .received_requests()
        .await
        .expect("mock recorded requests")
        .into_iter()
        .find(|r| r.url.path().ends_with("/envelopes"))
        .expect("an envelope-create POST was made");
    let posted = String::from_utf8_lossy(&envelope_post.body);
    assert!(
        posted.contains("nlsig-client-signature-1"),
        "client signature anchor must reach DocuSign: {posted}"
    );
    assert!(
        posted.contains("nlsig-firm-signature-1"),
        "firm countersignature anchor must reach DocuSign"
    );
    let posted: serde_json::Value = serde_json::from_slice(&envelope_post.body).unwrap();
    assert_eq!(posted["recipients"]["signers"][1]["name"], "Signer");
    assert_eq!(
        posted["recipients"]["signers"][1]["email"],
        "signer@example.com"
    );
    assert_eq!(
        posted["emailBlurb"],
        "Please sign the onboarding retainer in order for us to represent you."
    );

    // 3. Provider posts a validly-signed completion callback → END.
    let body = completion_body();
    let signature = sign_hmac_sha256_b64(HMAC_KEY.as_bytes(), &body);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhook/esignature/any-token")
                .header("content-type", "application/json")
                .header("x-docusign-signature-1", signature)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "body: {}",
        body_string(resp).await
    );

    let row = store::notations::find_by_id(&application_store, nid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "END");
    let final_state =
        StateMachineRuntime::current_state(runtime.as_ref(), MachineKind::Workflow, nid)
            .await
            .unwrap();
    assert_eq!(final_state.as_str(), "END");

    // 4. The completion webhook archived the executed document set —
    // the signed retainer + Certificate of Completion — to storage.
    let signed = storage_handle
        .get(&store::notations::signed_document_storage_key(nid))
        .await
        .expect("signed retainer archived")
        .bytes;
    assert_eq!(signed, b"%PDF-signed-retainer");
    let cert = storage_handle
        .get(&store::notations::certificate_of_completion_storage_key(
            nid,
        ))
        .await
        .expect("certificate of completion archived")
        .bytes;
    assert_eq!(cert, b"%PDF-certificate");
}

async fn assert_declaration_recipient_checked_before_send(
    docusign: &MockServer,
    before_send: usize,
) {
    let requests = docusign.received_requests().await.unwrap();
    let send_requests = &requests[before_send..];
    let envelope = format!("/v2.1/accounts/{ACCOUNT_ID}/envelopes/{ENVELOPE_ID}");
    let dispatch = send_requests
        .iter()
        .position(|request| request.method.as_str() == "PUT" && request.url.path() == envelope)
        .expect("the explicit send dispatches the recorded draft");
    let recipients = format!("{envelope}/recipients");
    assert!(
        send_requests[..dispatch].iter().any(|request| {
            request.method.as_str() == "GET" && request.url.path() == recipients
        }),
        "the explicit send reads the recorded client recipient before dispatch"
    );
}

async fn assert_declaration_draft(docusign: &MockServer) {
    use base64::Engine as _;
    let requests = docusign.received_requests().await.unwrap();
    let [draft] = requests
        .iter()
        .filter(|request| request.url.path().ends_with("/envelopes"))
        .collect::<Vec<_>>()
        .try_into()
        .expect("one provider draft");
    let body: serde_json::Value = serde_json::from_slice(&draft.body).unwrap();
    let signers = body["recipients"]["signers"].as_array().unwrap();
    assert_eq!(signers.len(), 1);
    assert_eq!(signers[0]["email"], "libra@example.com");
    for (tabs, anchor) in [
        ("signHereTabs", "nlsig-client-signature-1"),
        ("dateSignedTabs", "nlsig-client-date-1"),
    ] {
        let tabs = signers[0]["tabs"][tabs].as_array().unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0]["anchorString"], anchor);
    }
    let rendered = base64::engine::general_purpose::STANDARD
        .decode(body["documents"][0]["documentBase64"].as_str().unwrap())
        .unwrap();
    assert!(rendered.starts_with(b"%PDF-"));
    assert_eq!(
        pdf::occurrence_count(&rendered, DECLARATION_COURT).unwrap(),
        1,
        "The approved document carries the configured court caption"
    );
}

#[tokio::test]
async fn a_pre_filing_declaration_goes_from_review_to_signed_pdf_and_certificate() {
    with_postgres(async {
        let SentLoop {
            app,
            application_store: db,
            nid,
            _storage_directory,
            docusign,
            ..
        } = signature_loop(None, true).await;
        assert_declaration_draft(&docusign).await;
        let body = completion_body();
        let signature = sign_hmac_sha256_b64(HMAC_KEY.as_bytes(), &body);
        let completed = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/webhook/esignature/any-token")
                    .header("content-type", "application/json")
                    .header("x-docusign-signature-1", signature)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            completed.status(),
            StatusCode::OK,
            "{}",
            body_string(completed).await
        );
        let notation = store::notations::find_by_id(&db, nid)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(notation.state, "END");
        let envelope = ENVELOPE_ID.parse().unwrap();
        let filed = store::assets::for_docusign_envelope(&db, notation.project_id, envelope)
            .await
            .unwrap();
        let signed = filed
            .iter()
            .find(|asset| asset.filename.as_deref() == Some("declaration_signed.pdf"))
            .unwrap();
        let certificate = filed
            .iter()
            .find(|asset| asset.filename.as_deref() == Some("declaration_certificate.pdf"))
            .unwrap();
        assert_eq!(certificate.visibility, "internal");
        assert_eq!(filed.len(), 2);
        assert_eq!(
            signed.signing.as_ref().unwrap().method,
            store::documents::SigningMethod::Docusign
        );

        let mut caption = store::matter_captions::for_project(&db, notation.project_id)
            .await
            .unwrap()
            .unwrap()
            .matter;
        assert!(caption.case_number.is_empty());
        caption.case_number = "SYNTHETIC-CASE-1".into();
        store::matter_captions::replace_for_project(&db, notation.project_id, Some(&caption))
            .await
            .unwrap();
        let reread = store::assets::find_by_id(&db, signed.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reread.sha256_hex, signed.sha256_hex);
        assert_eq!(
            store::signatures::request_id_for_notation(&db, nid)
                .await
                .unwrap()
                .as_deref(),
            Some(ENVELOPE_ID)
        );
    })
    .await;
}

/// The acceptance evidence for a journaled webhook (ENG-787): a worker
/// that died between journaling the verified receipt and consuming it
/// loses nothing — the next boot's sweep replays the receipt through the
/// same consumption path first delivery ran, and the loop closes.
#[tokio::test]
async fn journaled_receipt_recovers_after_a_mid_delivery_death() {
    with_postgres(check_journaled_receipt_recovers_after_a_mid_delivery_death()).await;
}

async fn check_journaled_receipt_recovers_after_a_mid_delivery_death() {
    let SentLoop {
        replay_state,
        application_store,
        storage,
        nid,
        runtime,
        ..
    } = sent_loop().await;

    // The worker's last durable act: the verified receipt is in the
    // journal and nothing was consumed. The webhook never reaches the
    // router in this test — the delivery died here.
    store::signature_webhook_journal::journal_verified_receipt(
        &application_store,
        store::signatures::SignatureProvider::DocuSign,
        ENVELOPE_ID,
        store::signatures::SignatureState::Completed.as_str(),
        &String::from_utf8_lossy(&completion_body()),
    )
    .await
    .unwrap();
    let row = store::notations::find_by_id(&application_store, nid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.state, "sent_for_signature__pending",
        "the crash ate the delivery, not the workflow"
    );

    // The next boot's sweep replays the pending receipt.
    portal::esignature_webhook::replay_pending_receipts(&replay_state, 100)
        .await
        .unwrap();

    // The loop closed: END, the signature stamped, the executed
    // documents archived, the journal drained.
    let row = store::notations::find_by_id(&application_store, nid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "END");
    let final_state =
        StateMachineRuntime::current_state(runtime.as_ref(), MachineKind::Workflow, nid)
            .await
            .unwrap();
    assert_eq!(final_state.as_str(), "END");
    let signature = store::signatures::by_provider(
        &application_store,
        store::signatures::SignatureProvider::DocuSign,
        ENVELOPE_ID,
    )
    .await
    .unwrap()
    .expect("the envelope's signature row");
    assert_eq!(
        signature.state,
        store::signatures::SignatureState::Completed
    );
    assert!(signature.signed_at.is_some(), "the sweep stamped signed_at");
    let signed = storage
        .get(&store::notations::signed_document_storage_key(nid))
        .await
        .expect("signed retainer archived by the sweep")
        .bytes;
    assert_eq!(signed, b"%PDF-signed-retainer");
    let cert = storage
        .get(&store::notations::certificate_of_completion_storage_key(
            nid,
        ))
        .await
        .expect("certificate of completion archived by the sweep")
        .bytes;
    assert_eq!(cert, b"%PDF-certificate");
    let pending = store::signature_webhook_journal::pending_receipts(&application_store, 100)
        .await
        .unwrap();
    assert!(
        pending.is_empty(),
        "the journal shows the event recovered, not lost"
    );
}

/// A redelivery of an already-consumed event is answered from the
/// journal with 200: the workflow is not signaled twice and the event
/// key keeps its one receipt row.
#[tokio::test]
async fn a_redelivered_completion_is_answered_from_the_journal() {
    with_postgres(check_redelivered_completion_is_answered_from_the_journal()).await;
}

async fn check_redelivered_completion_is_answered_from_the_journal() {
    let SentLoop {
        app,
        application_store,
        nid,
        docusign,
        ..
    } = sent_loop().await;

    let body = completion_body();
    let signature = sign_hmac_sha256_b64(HMAC_KEY.as_bytes(), &body);
    // The first delivery consumes the event and closes the loop; the
    // second is the provider's redelivery of the same event.
    for delivery in 0..2 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/webhook/esignature/any-token")
                    .header("content-type", "application/json")
                    .header("x-docusign-signature-1", signature.clone())
                    .body(Body::from(body.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "delivery {delivery} status: {}",
            body_string(resp).await
        );
    }

    let row = store::notations::find_by_id(&application_store, nid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "END", "the redelivery must not re-run the loop");
    let receipt = store::signature_webhook_journal::by_event(
        &application_store,
        store::signatures::SignatureProvider::DocuSign,
        ENVELOPE_ID,
        store::signatures::SignatureState::Completed.as_str(),
    )
    .await
    .unwrap()
    .expect("the completion event's receipt row");
    assert!(
        receipt.consumed_at.is_some(),
        "one consumed row for the event"
    );

    let documents = store::assets::for_project(&application_store, row.project_id)
        .await
        .unwrap();
    let mut filed: Vec<_> = documents
        .iter()
        .filter(|asset| asset.source.as_deref() == Some("docusign"))
        .collect();
    filed.sort_by_key(|asset| asset.filename.as_deref());
    let envelope_id = Some(Uuid::parse_str(ENVELOPE_ID).unwrap());
    assert_eq!(filed.len(), 2);
    for (asset, expected_suffix, visibility) in [
        (filed[0], "_certificate.pdf", "internal"),
        (filed[1], "_signed.pdf", "client"),
    ] {
        assert!(asset
            .filename
            .as_deref()
            .unwrap()
            .ends_with(expected_suffix));
        assert_eq!(asset.visibility, visibility);
        assert_eq!(
            store::document_pointers::envelope_id_from_asset_metadata(asset.metadata.as_ref()),
            envelope_id
        );
    }

    let requests = docusign.received_requests().await.unwrap();
    for document in ["combined", "certificate"] {
        let path =
            format!("/v2.1/accounts/{ACCOUNT_ID}/envelopes/{ENVELOPE_ID}/documents/{document}");
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.url.path() == path)
                .count(),
            1,
            "a duplicate receipt must not fetch {document} again",
        );
    }
}

/// One unrecoverable receipt never stops the backlog: a receipt whose
/// correlation is missing stays pending with the failure named, while
/// the good receipt behind it recovers in the same sweep.
#[tokio::test]
async fn a_failed_replay_keeps_its_receipt_pending_and_the_backlog_moving() {
    with_postgres(check_failed_replay_keeps_its_receipt_pending_and_the_backlog_moving()).await;
}

async fn check_failed_replay_keeps_its_receipt_pending_and_the_backlog_moving() {
    let SentLoop {
        replay_state,
        application_store,
        storage,
        nid,
        runtime,
        ..
    } = sent_loop().await;

    // A completion for an envelope no signature row names — verified
    // bytes, so the journal takes it; replay cannot correlate it. Plus
    // the real completion behind it.
    store::signature_webhook_journal::journal_verified_receipt(
        &application_store,
        store::signatures::SignatureProvider::DocuSign,
        "env-never-sent",
        store::signatures::SignatureState::Completed.as_str(),
        "{\"event\":\"envelope-completed\",\"data\":{\"envelopeId\":\"env-never-sent\"}}",
    )
    .await
    .unwrap();
    store::signature_webhook_journal::journal_verified_receipt(
        &application_store,
        store::signatures::SignatureProvider::DocuSign,
        ENVELOPE_ID,
        store::signatures::SignatureState::Completed.as_str(),
        &String::from_utf8_lossy(&completion_body()),
    )
    .await
    .unwrap();

    portal::esignature_webhook::replay_pending_receipts(&replay_state, 100)
        .await
        .unwrap();

    // The good receipt recovered through the same sweep.
    let row = store::notations::find_by_id(&application_store, nid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "END");
    let signed = storage
        .get(&store::notations::signed_document_storage_key(nid))
        .await
        .expect("signed retainer archived by the sweep")
        .bytes;
    assert_eq!(signed, b"%PDF-signed-retainer");
    let final_state =
        StateMachineRuntime::current_state(runtime.as_ref(), MachineKind::Workflow, nid)
            .await
            .unwrap();
    assert_eq!(final_state.as_str(), "END");

    // The uncorrelatable one stays pending with the failure named —
    // visible, retryable, and not blocking the next receipt.
    let pending = store::signature_webhook_journal::pending_receipts(&application_store, 100)
        .await
        .unwrap();
    assert_eq!(
        pending.len(),
        1,
        "only the uncorrelatable receipt stays pending"
    );
    assert_eq!(pending[0].provider_id, "env-never-sent");
    let failure = pending[0]
        .last_error
        .clone()
        .expect("the failure is named on the receipt");
    assert!(
        failure.contains("no signature row"),
        "the failure names the problem: {failure}"
    );
}
