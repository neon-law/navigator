//! Inbox routing through the mounted HTTP doors, a native database, and a model double.

use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
    Router,
};
use serde_json::{json, Value};
use store::{
    application_store::ApplicationStore,
    cases::{self, NewCase},
    inbox::{self, IngestInbound, IngestedInbound},
    persons::{self, NewPerson, Role},
    test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_required_postgres},
};
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

const OCCURRED: &str = "2026-01-01T12:00:00Z";
const FEDERAL_FORUM: &str = "Northern District of California";
const FEDERAL_DOCKET: &str = "0:00-cv-00001";
const FEDERAL_NOTICE: &str = "U.S. District Court\nCalifornia Northern District\n\
    Notice of Electronic Filing\nCase Number: 0:00-cv-00001\n\
    Document Number: 1\nDocket Text: Synthetic filing.";

async fn intake(
    db: &ApplicationStore,
    firm: Uuid,
    id: &str,
    sender: &str,
    subject: &str,
    body: &str,
    raw_storage_key: Option<&str>,
) -> IngestedInbound {
    inbox::ingest_inbound(
        db,
        &IngestInbound {
            firm_id: firm,
            brand_key: None,
            interaction_type: None,
            provider_post_id: None,
            parent_provider_message_id: None,
            visibility: None,
            channel: inbox::channel::EMAIL,
            provider_account: "intake@example.test",
            provider_message_id: id,
            provider_thread_ref: Some(id),
            external_address: sender,
            external_name: None,
            subject: Some(subject),
            body,
            raw_storage_key,
            source_page: None,
            source_channel: None,
            matter_consent: false,
            promotional_opt_in: false,
            email_conversation_id: None,
            attachments: Vec::new(),
            project_id: None,
            occurred_at: OCCURRED,
        },
    )
    .await
    .expect("record the synthetic delivery")
}

async fn open_case(
    db: &ApplicationStore,
    project_id: Uuid,
    forum: &str,
    docket: &str,
) -> cases::Case {
    cases::open_case(
        db,
        &NewCase {
            project_id,
            caption: "Synthetic case",
            forum: Some(forum),
            jurisdiction: None,
            docket_number: Some(docket),
            judge: None,
            posture: "unknown",
        },
    )
    .await
    .unwrap()
}

fn court_sender() -> String {
    // The notice matcher requires a registered court domain and a sender
    // ending in the CM/ECF reply suffix. This local part is synthetic.
    let court_domain = "cand.uscourts.gov";
    format!("fixture_ecf_reply@{court_domain}")
}

async fn inbox_app(db: ApplicationStore, jev: Option<typesafe::JevClient>) -> Router {
    inbox_router(portal::test_support::app_state(db).await, jev)
}

fn inbox_router(mut state: portal::AppState, jev: Option<typesafe::JevClient>) -> Router {
    state.policy = portal::policy::PolicyClient::embedded().unwrap();
    let api = portal::api::ApiState {
        application_store: state.application_store.clone(),
        email: state.email.clone(),
        bootstrap_owner_email: None,
        bootstrap_company: "Synthetic Firm".into(),
        questionnaire_runtime: state.questionnaire_runtime.clone(),
        storage: state.storage.clone(),
        workflow_runtime: state.workflow_runtime.clone(),
        assets_storage: state.assets_storage.clone(),
        forms_registry: state.forms_registry.clone(),
        signature_provider: state.signature_provider.clone(),
        contract_reviewer: state.contract_reviewer.clone(),
        integration_providers: state.integration_providers.clone(),
        billing_provider: state.billing_provider.clone(),
        canonical_base_url: None,
        jev,
    };
    portal::gated(&state, portal::api::routes().with_state(api))
        .layer(tower_cookies::CookieManagerLayer::new())
}

async fn post(
    app: &Router,
    (actor, role): (Uuid, Role),
    door: &str,
    body: Value,
) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/app/api/inbox/{door}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    header::AUTHORIZATION,
                    portal::test_support::bearer_header_with_person(role, actor),
                )
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|error| panic!("{status}: {error}: {}", String::from_utf8_lossy(&bytes)));
    (status, value)
}

fn row_for(rows: &Value, message: Uuid) -> &Value {
    rows.as_array()
        .expect("assignment preview rows")
        .iter()
        .find(|row| row["message"] == json!(message))
        .expect("preview includes the requested message")
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Compare closed and open model gates on the same Inbox.
async fn court_matches_precede_jev_and_only_unresolved_mail_gets_scoped_choices() {
    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, actor) = seed_firm_with_new_brand(&db, "synthetic-route").await;
        let (foreign, _) = seed_firm_with_new_brand(&db, "synthetic-other-route").await;
        let matched = seed_project_on_firm(&db, Some(firm), "Synthetic Federal").await;
        let wrong_court = seed_project_on_firm(&db, Some(firm), "Synthetic State").await;
        let foreign_project =
            seed_project_on_firm(&db, Some(foreign), "Synthetic Other Firm").await;
        open_case(&db, matched.id, FEDERAL_FORUM, "0:00-cv-00001-ABC").await;
        open_case(&db, wrong_court.id, "Synthetic State Court", FEDERAL_DOCKET).await;
        open_case(&db, foreign_project.id, FEDERAL_FORUM, FEDERAL_DOCKET).await;

        let sender = court_sender();
        let exact = intake(
            &db,
            firm,
            "exact@example.test",
            &sender,
            "Exact notice",
            FEDERAL_NOTICE,
            None,
        )
        .await;
        let unresolved = intake(
            &db,
            firm,
            "unmatched@example.test",
            &sender,
            "Activity in Case 0:00-cv-00002 Synthetic notice",
            &FEDERAL_NOTICE.replace(FEDERAL_DOCKET, "0:00-cv-00002"),
            None,
        )
        .await;
        let closed = inbox_app(db.clone(), None).await;
        let (status, rows) = post(&closed, (actor, Role::Admin), "assign-matches", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{rows}");
        assert_eq!(
            row_for(&rows, exact.message_id)["decision"]["project_id"],
            json!(matched.id)
        );
        let refused = row_for(&rows, unresolved.message_id);
        let last_step = refused["steps"].as_array().unwrap().last().unwrap();
        assert_eq!(last_step["reason"], "jev_gate_closed", "{refused}");

        let model = MockServer::start().await;
        let option = matched.id.to_string();
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": typesafe::MODEL_ID,
                "answers": { typesafe::QUESTION_ID: {
                    "type": "choice",
                    "choice": option,
                    "confidence": 0.8,
                    "probabilities": { (&option): 0.8, "none": 0.2 },
                }}
            })))
            .expect(1)
            .mount(&model)
            .await;
        let app = inbox_app(
            db.clone(),
            Some(typesafe::JevClient::new(&model.uri(), "test-key")),
        )
        .await;
        let (status, rejected) = post(
            &app,
            (actor, Role::Admin),
            "assign-matches",
            json!({"apply": true}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
        assert!(model.received_requests().await.unwrap().is_empty());
        let (status, rows) = post(&app, (actor, Role::Admin), "assign-matches", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{rows}");
        let exact = row_for(&rows, exact.message_id);
        assert_eq!(
            exact["decision"],
            json!({"decision": "assigned", "project_id": matched.id})
        );
        assert_eq!(exact["steps"][1]["step"], "case_lookup");
        assert_eq!(exact["steps"][1]["jurisdiction"], "US");
        assert_eq!(exact["steps"][1]["court_state"], "CA");
        assert_eq!(exact["applied"], false);
        let unresolved = row_for(&rows, unresolved.message_id);
        assert_eq!(
            unresolved["decision"],
            json!({"decision": "proposed", "project_id": matched.id})
        );
        assert_eq!(unresolved["steps"][2]["step"], "jev_scoped");
        assert_eq!(unresolved["steps"][2]["jev_options"], 2);
        assert_eq!(unresolved["applied"], false);
        let requests = model.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let payload: Value = serde_json::from_slice(&requests[0].body).unwrap();
        let options = payload["questions"][typesafe::QUESTION_ID]["criteria"]
            .as_object()
            .unwrap();
        assert_eq!(options.len(), 2);
        assert!(options.contains_key(&option));
        assert!(options.contains_key(typesafe::NONE_OPTION));
        assert!(store::communications::for_project(&db, matched.id)
            .await
            .unwrap()
            .is_empty());
    })
    .await;
}

#[tokio::test]
async fn federal_notice_filing_replays_the_same_docket_entry() {
    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, _) = seed_firm_with_new_brand(&db, "synthetic-nef-replay").await;
        let project = seed_project_on_firm(&db, Some(firm), "Synthetic Docket").await;
        let actor = persons::create(
            &db,
            &NewPerson::with_role("Synthetic Reviewer", "reviewer@example.test", Role::Owner),
        )
        .await
        .unwrap()
        .id;
        store::projects::add_participation(
            &db,
            project.id,
            actor,
            store::projects::participation_for_role(Role::Owner),
        )
        .await
        .unwrap();
        let case = open_case(&db, project.id, FEDERAL_FORUM, FEDERAL_DOCKET).await;
        let sender = court_sender();
        let raw = format!(
            "From: {sender}\r\nTo: intake@example.test\r\n\
             Date: Thu, 01 Jan 2026 12:00:00 +0000\r\n\
             Message-ID: <docket@example.test>\r\n\
             Subject: Notice of Electronic Filing\r\n\r\n{}\r\n",
            FEDERAL_NOTICE.replace('\n', "\r\n"),
        );
        let state = portal::test_support::app_state(db.clone()).await;
        let raw_digest = store::assets::sha256_hex(raw.as_bytes());
        let key = format!("mail/{raw_digest}.eml");
        state
            .storage
            .put(&key, raw.as_bytes(), "message/rfc822")
            .await
            .unwrap();
        let delivery = intake(
            &db,
            firm,
            "docket@example.test",
            &sender,
            "Notice of Electronic Filing",
            FEDERAL_NOTICE,
            Some(&key),
        )
        .await;
        let storage = state.storage.clone();
        let app = inbox_router(state, None);
        let request = json!({"message": delivery.message_id, "apply": true});
        let (status, before_approval) =
            post(&app, (actor, Role::Owner), "process", request.clone()).await;
        assert_eq!(status, StatusCode::OK, "{before_approval}");
        assert_eq!(before_approval["nef"]["outcome"], "no_project");
        assert!(cases::docket(&db, case.id).await.unwrap().is_empty());

        inbox::assign(&db, actor, delivery.conversation_id, project.id)
            .await
            .unwrap();
        let (status, filed) = post(&app, (actor, Role::Owner), "process", request.clone()).await;
        assert_eq!(status, StatusCode::OK, "{filed}");
        assert_eq!(filed["nef"]["outcome"], "filed");
        assert_eq!(filed["nef"]["filed_documents"], 1);
        let (status, replayed) = post(&app, (actor, Role::Owner), "process", request).await;
        assert_eq!(status, StatusCode::OK, "{replayed}");
        assert_eq!(replayed["nef"]["outcome"], "already_recorded");
        assert_eq!(filed["nef"]["entry_id"], replayed["nef"]["entry_id"]);
        let entries = cases::docket(&db, case.id).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(json!(entries[0].id), filed["nef"]["entry_id"]);
        let originals = store::assets::for_project(&db, project.id).await.unwrap();
        assert_eq!(originals.len(), 1);
        let object = storage.get(&originals[0].storage_key).await.unwrap();
        assert_eq!(object.bytes, raw.as_bytes());
    })
    .await;
}

async fn forward(app: &Router, secret: &str, receiving_route: &str, raw: &str) -> StatusCode {
    let envelope = json!({"from": "forwarder@example.test", "to": [receiving_route]});
    let body = format!(
        "--synthetic-forward\r\nContent-Disposition: form-data; name=\"envelope\"\r\n\r\n{envelope}\r\n\
         --synthetic-forward\r\nContent-Disposition: form-data; name=\"email\"\r\n\r\n{raw}\r\n\
         --synthetic-forward--\r\n"
    );
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/webhook/sendgrid/inbound/{secret}"))
                .header(
                    header::CONTENT_TYPE,
                    "multipart/form-data; boundary=synthetic-forward",
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    response.status()
}

#[tokio::test]
async fn forwarded_copies_follow_the_receiving_envelope_and_wait_for_project_review() {
    use store::inbox_triage::{self, TriageDisposition};

    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, actor) = seed_firm_with_new_brand(&db, "synthetic-forwards").await;
        let (other_firm, other_actor) =
            seed_firm_with_new_brand(&db, "synthetic-other-inbox").await;
        let project = seed_project_on_firm(&db, Some(firm), "Synthetic Forward Destination").await;
        let case = open_case(&db, project.id, FEDERAL_FORUM, FEDERAL_DOCKET).await;
        let receiving_route = "shared@receiver.example.test";
        let other_route = "other@receiver.example.test";
        let mailbox = inbox::mailboxes::create_shared_mailbox(
            actor,
            firm,
            "first-inbox@example.test",
            receiving_route,
        )
        .await
        .unwrap();
        let other_mailbox = inbox::mailboxes::create_shared_mailbox(
            other_actor,
            other_firm,
            "second-inbox@example.test",
            other_route,
        )
        .await
        .unwrap();

        for (reviewer, mailbox_id) in [(actor, mailbox.id), (other_actor, other_mailbox.id)] {
            inbox::mailboxes::set_mailbox_grant(reviewer, mailbox_id, reviewer, None, true)
                .await
                .unwrap();
        }

        // Both copies carry a Project instruction and a To header naming the
        // second mailbox. The configured transport envelope owns delivery.
        let raw = format!(
            "From: forwarder@example.test\r\nTo: {other_route}\r\n\
             Date: Thu, 01 Jan 2026 12:00:00 +0000\r\n\
             Message-ID: <forwarded@example.test>\r\n\
             Subject: Fwd: Notice of Electronic Filing\r\n\r\n\
             PROJECT: {}\r\nForwarded CM/ECF mail:\r\n{}\r\n",
            project.code,
            FEDERAL_NOTICE.replace('\n', "\r\n"),
        );
        let mut state = portal::test_support::app_state(db.clone()).await;
        state.inbound_email_secret = Some("synthetic-inbound".into());
        let webhook = portal::router(state);
        assert_eq!(
            forward(&webhook, "wrong-secret", receiving_route, &raw).await,
            StatusCode::UNAUTHORIZED
        );
        assert!(inbox_triage::list_for_review(&db, actor)
            .await
            .unwrap()
            .is_empty());
        for route in [receiving_route, receiving_route, other_route, other_route] {
            assert_eq!(
                forward(&webhook, "synthetic-inbound", route, &raw).await,
                StatusCode::ACCEPTED
            );
        }
        let first = inbox_triage::list_for_review(&db, actor).await.unwrap();
        let second = inbox_triage::list_for_review(&db, other_actor)
            .await
            .unwrap();
        assert_eq!(first.len(), 1, "replayed delivery in the first mailbox");
        assert_eq!(second.len(), 1, "replayed delivery in the second mailbox");
        assert_ne!(first[0].triage.message_id, second[0].triage.message_id);
        assert!(first[0]
            .triage
            .suggested_project_id
            .is_none_or(|suggested| suggested == project.id));
        assert!(second[0].triage.suggested_project_id.is_none());
        for (row, mailbox_id) in [(&first[0], mailbox.id), (&second[0], other_mailbox.id)] {
            assert_eq!(row.triage.disposition, TriageDisposition::NeedsHuman);
            let conversation = inbox::conversation_by_id(&db, row.conversation_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(conversation.mailbox_id, Some(mailbox_id));
            assert!(conversation.project_id.is_none());
        }

        let app = inbox_app(db.clone(), None).await;
        let (status, preview) = post(
            &app,
            (actor, Role::Admin),
            "process",
            json!({"message": first[0].triage.message_id}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{preview}");
        assert_eq!(preview["computed_route"], "other");
        assert!(preview["project_id"].is_null());
        assert!(preview["recorded_route"].is_null());
        assert!(cases::docket(&db, case.id).await.unwrap().is_empty());
        assert!(store::communications::for_project(&db, project.id)
            .await
            .unwrap()
            .is_empty());
    })
    .await;
}
