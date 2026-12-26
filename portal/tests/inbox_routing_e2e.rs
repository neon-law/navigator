//! Inbox routing through the mounted HTTP doors, a native database, and a model double.

use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
    Router,
};
use base64::Engine as _;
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
        assert_eq!(exact["steps"][0]["step"], "already_filed");
        assert_eq!(exact["steps"][0]["outcome"], "continue");
        assert_eq!(exact["steps"][2]["step"], "case_lookup");
        assert_eq!(exact["steps"][2]["jurisdiction"], "US");
        assert_eq!(exact["steps"][2]["court_state"], "CA");
        assert_eq!(exact["applied"], false);
        let unresolved = row_for(&rows, unresolved.message_id);
        assert_eq!(
            unresolved["decision"],
            json!({"decision": "proposed", "project_id": matched.id})
        );
        assert_eq!(unresolved["steps"][3]["step"], "jev_scoped");
        assert_eq!(unresolved["steps"][3]["jev_options"], 2);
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
    deliver(app, secret, receiving_route, raw, "").await
}

async fn deliver(
    app: &Router,
    secret: &str,
    receiving_route: &str,
    raw: &str,
    dkim: &str,
) -> StatusCode {
    let envelope = json!({"from": "forwarder@example.test", "to": [receiving_route]});
    let body = format!(
        "--synthetic-forward\r\nContent-Disposition: form-data; name=\"envelope\"\r\n\r\n{envelope}\r\n\
         --synthetic-forward\r\nContent-Disposition: form-data; name=\"dkim\"\r\n\r\n{dkim}\r\n\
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

#[tokio::test]
async fn a_group_relay_keeps_its_author_and_a_teammates_reply_is_outgoing() {
    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, actor) = seed_firm_with_new_brand(&db, "synthetic-group-relay").await;
        let teammate = persons::find_by_id(&db, actor).await.unwrap().unwrap();
        let group = "desk@group.example.test";
        let route = "desk@receiver.example.test";
        let mailbox = inbox::mailboxes::create_shared_mailbox(actor, firm, group, route)
            .await
            .unwrap();
        inbox::mailboxes::set_mailbox_grant(actor, mailbox.id, actor, None, true)
            .await
            .unwrap();
        let mut state = portal::test_support::app_state(db.clone()).await;
        state.inbound_email_secret = Some("synthetic-inbound".into());
        let webhook = portal::router(state);
        let send = |raw: String, dkim: &'static str| {
            let webhook = webhook.clone();
            async move { deliver(&webhook, "synthetic-inbound", route, &raw, dkim).await }
        };

        // The Group rewrote From for a strict-DMARC author.
        let relayed = format!(
            "From: 'Synthetic Client' via Desk <{group}>\r\n\
             X-Original-From: Synthetic Client <client@strict.example.test>\r\n\
             To: {group}\r\nDate: Thu, 01 Jan 2026 12:00:00 +0000\r\n\
             Message-ID: <question@strict.example.test>\r\n\
             Subject: Synthetic question\r\n\r\n\
             The response in Case No. A-24-123456-D is due January 5, 2027.\r\n"
        );
        assert_eq!(send(relayed, "").await, StatusCode::ACCEPTED);
        let review = store::inbox_triage::list_for_review(&db, actor)
            .await
            .unwrap();
        assert_eq!(review.len(), 1);
        assert_eq!(review[0].sender, "client@strict.example.test");
        let conversation = review[0].conversation_id;

        let reply = |id: &str| {
            format!(
                "From: Synthetic Teammate <{}>\r\n\
                 To: client@strict.example.test, {group}\r\n\
                 Date: Thu, 01 Jan 2026 13:00:00 +0000\r\n\
                 Message-ID: <{id}@example.com>\r\n\
                 In-Reply-To: <question@strict.example.test>\r\n\
                 Subject: Re: Synthetic question\r\n\r\nSynthetic answer.\r\n",
                teammate.email
            )
        };
        // Authenticated teammate mail joins the thread as outgoing for review.
        assert_eq!(
            send(reply("answer"), "{@example.com : pass}").await,
            StatusCode::ACCEPTED
        );
        assert_eq!(
            store::inbox_triage::list_for_review(&db, actor)
                .await
                .unwrap()
                .len(),
            2
        );
        let detail = inbox::intake_detail(&db, actor, conversation)
            .await
            .unwrap();
        assert_eq!(detail.messages.len(), 2);
        assert_eq!(detail.messages[1].direction, inbox::direction::OUTBOUND);
        assert_eq!(detail.messages[1].author_person_id, Some(actor));
        // The inbound email keeps what it said about dates and cases; the
        // Firm's own reply is not read.
        let facts = detail.messages[0].correspondence_facts.as_ref().unwrap();
        assert_eq!(facts.case_numbers, ["A-24-123456-D"]);
        assert_eq!(
            facts.dates,
            [store::correspondence::DetectedDate {
                date: chrono::NaiveDate::from_ymd_opt(2027, 1, 5).unwrap(),
                deadline: true,
            }]
        );
        assert!(detail.messages[1].correspondence_facts.is_none());
        assert_eq!(
            detail.conversation.external_address,
            "client@strict.example.test"
        );

        // The same address without a DKIM pass stays inbound and is reviewed.
        assert_eq!(send(reply("unsigned"), "").await, StatusCode::ACCEPTED);
        assert_eq!(
            store::inbox_triage::list_for_review(&db, actor)
                .await
                .unwrap()
                .len(),
            3
        );
    })
    .await;
}

#[tokio::test]
async fn a_teammates_relayed_copy_is_filed_to_the_recipients_project_once_approved() {
    use store::participation::{AddParticipantCommand, DriActor, DriRequest};

    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, actor) = seed_firm_with_new_brand(&db, "synthetic-relayed-copy").await;
        let project = seed_project_on_firm(&db, Some(firm), "Synthetic Group Matter").await;
        let client_email = "client@outside.example.test";
        let client = persons::create(
            &db,
            &NewPerson::with_role("Synthetic Client", client_email, Role::Client),
        )
        .await
        .unwrap()
        .id;
        for person_id in [client, actor] {
            store::participation::add_participant(
                &db,
                &AddParticipantCommand {
                    person_id,
                    project_id: project.id,
                    dri: DriRequest::Unchanged,
                    actor: DriActor::System,
                },
            )
            .await
            .unwrap();
        }
        let teammate = persons::find_by_id(&db, actor).await.unwrap().unwrap();
        let group = "desk@group.example.test";
        let route = "desk@receiver.example.test";
        let mailbox = inbox::mailboxes::create_shared_mailbox(actor, firm, group, route)
            .await
            .unwrap();
        inbox::mailboxes::set_mailbox_grant(actor, mailbox.id, actor, None, true)
            .await
            .unwrap();
        let mut state = portal::test_support::app_state(db.clone()).await;
        state.inbound_email_secret = Some("synthetic-inbound".into());
        let webhook = portal::router(state);

        // A replayed copy adds nothing, and mail that reaches nobody outside
        // the Firm names no client to match.
        let to_client = format!("{client_email}, {group}");
        for (id, to) in [
            ("update", to_client.as_str()),
            ("update", to_client.as_str()),
            ("internal", group),
        ] {
            let raw = format!(
                "From: Synthetic Teammate <{}>\r\nTo: {to}\r\n\
                 Date: Thu, 01 Jan 2026 13:00:00 +0000\r\n\
                 Message-ID: <{id}@example.com>\r\n\
                 Subject: Synthetic update\r\n\r\nSynthetic update.\r\n",
                teammate.email
            );
            let dkim = "{@example.com : pass}";
            assert_eq!(
                deliver(&webhook, "synthetic-inbound", route, &raw, dkim).await,
                StatusCode::ACCEPTED
            );
        }
        let review = store::inbox_triage::list_for_review(&db, actor)
            .await
            .unwrap();
        assert_eq!(review.len(), 1);
        assert_eq!(review[0].triage.suggested_project_id, Some(project.id));
        let filed = || store::communications::for_project(&db, project.id);
        assert!(filed().await.unwrap().is_empty());

        let approval = store::inbox_triage::filing_action_for_review(&db, actor, &review[0])
            .await
            .unwrap()
            .expect("the relayed copy can be filed");
        for _ in 0..2 {
            store::inbox_triage::file_approved_message(&db, &approval)
                .await
                .unwrap();
        }
        let filed = filed().await.unwrap();
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0].channel, "email_outbound");

        assert_tagged_forward_is_reviewed(
            &db,
            &webhook,
            actor,
            &teammate.email,
            (project.id, &project.code),
        )
        .await;
    })
    .await;
}

/// A teammate's forward to the group alone waits for review when it opens with
/// the Project's exact code.
async fn assert_tagged_forward_is_reviewed(
    db: &ApplicationStore,
    webhook: &Router,
    actor: Uuid,
    sender: &str,
    project: (Uuid, &str),
) {
    let raw = format!(
        "From: Synthetic Teammate <{}>\r\nTo: desk@group.example.test\r\n\
         Date: Fri, 02 Jan 2026 13:00:00 +0000\r\n\
         Message-ID: <tagged@example.com>\r\n\
         Subject: Fwd: Synthetic notice\r\n\r\nPROJECT: {}\r\n\r\nSee below.\r\n",
        sender, project.1
    );
    assert_eq!(
        deliver(
            webhook,
            "synthetic-inbound",
            "desk@receiver.example.test",
            &raw,
            "{@example.com : pass}"
        )
        .await,
        StatusCode::ACCEPTED
    );
    let review = store::inbox_triage::list_for_review(db, actor)
        .await
        .unwrap();
    let tagged = review
        .iter()
        .find(|item| {
            item.triage
                .rationale
                .as_deref()
                .is_some_and(|reason| reason.contains("exact code"))
        })
        .expect("the tagged forward waits for review");
    assert_eq!(tagged.triage.suggested_project_id, Some(project.0));
    let approval = store::inbox_triage::filing_action_for_review(db, actor, tagged)
        .await
        .unwrap()
        .expect("the tagged forward can be filed");
    store::inbox_triage::file_approved_message(db, &approval)
        .await
        .unwrap();
}

const NOTICE_ID: &str = "notice-copy@example.test";
const NOTICE_BODY: &str = "Synthetic filing notice.";

fn notice_raw(mailbox: &str) -> String {
    format!(
        "From: clerk@court.example.test\r\nTo: {mailbox}\r\n\
         Date: Thu, 01 Jan 2026 12:00:00 +0000\r\n\
         Message-ID: <{NOTICE_ID}>\r\n\
         Subject: Synthetic notice\r\n\r\n{NOTICE_BODY}\r\n"
    )
}

async fn store_raw(state: &portal::AppState, raw: &str) -> String {
    let digest = store::assets::sha256_hex(raw.as_bytes());
    let key = format!("mail/{digest}.eml");
    state
        .storage
        .put(&key, raw.as_bytes(), "message/rfc822")
        .await
        .unwrap();
    key
}

async fn ingest_notice(
    db: &ApplicationStore,
    firm: Uuid,
    mailbox: &str,
    raw_storage_key: &str,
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
            provider_account: mailbox,
            provider_message_id: NOTICE_ID,
            provider_thread_ref: Some(NOTICE_ID),
            external_address: "clerk@court.example.test",
            external_name: None,
            subject: Some("Synthetic notice"),
            body: NOTICE_BODY,
            raw_storage_key: Some(raw_storage_key),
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
    .expect("record the synthetic mailbox copy")
}

async fn file_notice(app: &Router, actor: Uuid, project: Uuid, raw: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/app/api/projects/{project}/mail/eml"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    header::AUTHORIZATION,
                    portal::test_support::bearer_header_with_person(Role::Admin, actor),
                )
                .body(Body::from(
                    json!({
                        "raw_base64": base64::engine::general_purpose::STANDARD.encode(raw),
                    })
                    .to_string(),
                ))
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

#[tokio::test]
async fn mail_parse_filing_decides_already_filed_without_calling_the_classifier() {
    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, actor) = seed_firm_with_new_brand(&db, "synthetic-already-filed").await;
        let project = seed_project_on_firm(&db, Some(firm), "Synthetic Filed Notice").await;
        store::projects::add_participation(
            &db,
            project.id,
            actor,
            store::projects::participation_for_role(Role::Admin),
        )
        .await
        .unwrap();

        let mailbox = "lawyer@firm.example.test";
        let raw = notice_raw(mailbox);
        let state = portal::test_support::app_state(db.clone()).await;
        let key = store_raw(&state, &raw).await;
        let delivery = ingest_notice(&db, firm, mailbox, &key).await;

        let model = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": typesafe::MODEL_ID,
                "answers": { typesafe::QUESTION_ID: {
                    "type": "choice",
                    "choice": "none",
                    "confidence": 0.1,
                    "probabilities": { "none": 1.0 },
                }}
            })))
            .expect(0)
            .mount(&model)
            .await;
        let app = inbox_router(
            state,
            Some(typesafe::JevClient::new(&model.uri(), "test-key")),
        );

        let (status, filed) = file_notice(&app, actor, project.id, &raw).await;
        assert_eq!(status, StatusCode::CREATED, "{filed}");
        assert_eq!(
            store::communications::for_project(&db, project.id)
                .await
                .unwrap()
                .len(),
            1
        );

        let (status, rows) = post(&app, (actor, Role::Admin), "assign-matches", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{rows}");
        let row = row_for(&rows, delivery.message_id);
        assert_eq!(row["steps"][0]["step"], "already_filed", "{row}");
        assert_eq!(row["steps"][0]["outcome"], "already_filed", "{row}");
        assert_eq!(row["decision"]["decision"], "already_filed", "{row}");
        assert_eq!(row["archive"], true, "{row}");
        assert!(
            model.received_requests().await.unwrap().is_empty(),
            "already filed mail skips the classifier"
        );
    })
    .await;
}

#[tokio::test]
async fn two_mailbox_copies_of_one_notice_file_once_and_archive_twice() {
    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, actor) = seed_firm_with_new_brand(&db, "synthetic-mailbox-copies").await;
        let project = seed_project_on_firm(&db, Some(firm), "Synthetic Copy Notice").await;
        store::projects::add_participation(
            &db,
            project.id,
            actor,
            store::projects::participation_for_role(Role::Admin),
        )
        .await
        .unwrap();

        let first_mailbox = "lawyer@firm.example.test";
        let second_mailbox = "lawyer@other-firm.example.test";
        let first_raw = notice_raw(first_mailbox);
        let second_raw = notice_raw(second_mailbox);
        assert_ne!(
            store::assets::sha256_hex(first_raw.as_bytes()),
            store::assets::sha256_hex(second_raw.as_bytes()),
            "mailbox copies differ in the To header"
        );

        let state = portal::test_support::app_state(db.clone()).await;
        let first_key = store_raw(&state, &first_raw).await;
        let second_key = store_raw(&state, &second_raw).await;
        let first = ingest_notice(&db, firm, first_mailbox, &first_key).await;
        let second = ingest_notice(&db, firm, second_mailbox, &second_key).await;
        assert_ne!(first.message_id, second.message_id);

        let model = MockServer::start().await;
        let option = project.id.to_string();
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": typesafe::MODEL_ID,
                "answers": { typesafe::QUESTION_ID: {
                    "type": "choice",
                    "choice": option,
                    "confidence": 0.95,
                    "probabilities": { (&option): 0.95, "none": 0.05 },
                }}
            })))
            .expect(1)
            .mount(&model)
            .await;
        let app = inbox_router(
            state,
            Some(typesafe::JevClient::new(&model.uri(), "test-key")),
        );

        let (status, rows) = post(&app, (actor, Role::Admin), "assign-matches", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{rows}");
        let first_match = row_for(&rows, first.message_id);
        let second_match = row_for(&rows, second.message_id);
        assert_eq!(
            first_match["steps"][0]["step"], "already_filed",
            "{first_match}"
        );
        assert_eq!(
            first_match["steps"][0]["outcome"], "continue",
            "{first_match}"
        );
        assert_eq!(
            second_match["decision"], first_match["decision"],
            "the later copy attaches to the first copy's decision: {second_match}"
        );
        assert_eq!(
            second_match["copy_of"],
            json!(first.message_id),
            "{second_match}"
        );

        let (status, filed) = file_notice(&app, actor, project.id, &first_raw).await;
        assert_eq!(status, StatusCode::CREATED, "{filed}");
        let (status, replay) = file_notice(&app, actor, project.id, &second_raw).await;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["deduped"], true, "{replay}");
        assert_eq!(replay["communication_id"], filed["communication_id"]);
        assert_eq!(
            store::communications::for_project(&db, project.id)
                .await
                .unwrap()
                .len(),
            1
        );

        let (status, rows) = post(&app, (actor, Role::Admin), "assign-matches", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{rows}");
        let archives = rows
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["archive"] == true)
            .count();
        assert_eq!(archives, 2, "{rows}");
        for id in [first.message_id, second.message_id] {
            let row = row_for(&rows, id);
            assert_eq!(row["decision"]["decision"], "already_filed", "{row}");
            assert_eq!(row["steps"][0]["step"], "already_filed", "{row}");
        }
    })
    .await;
}
