//! Mounted Project Communication evidence through the real policy and PostgreSQL.

use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
    Router,
};
use base64::Engine as _;
use portal::session::SessionStore;
use serde_json::{json, Value};
use store::{
    application_store::ApplicationStore,
    communications::{self, IngestArgs},
    persons::{NewPerson, Person, Role},
    postgres::PostgresDb,
    projects::Project,
    test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_required_postgres},
};
use tower::ServiceExt;
use uuid::Uuid;

const MAILBOX: &str = "inbox@example.test";
const VENDOR: &str = "vendor@example.test";
const OCCURRED: &str = "2026-12-01T18:00:00Z";

struct Fixture {
    db: ApplicationStore,
    app: Router,
    project: Project,
    lawyer: Person,
    outsider: Person,
    client: Person,
}

async fn person(db: &ApplicationStore, email: &str, role: Role) -> Person {
    store::persons::create(
        db,
        &NewPerson::with_role("Synthetic participant", email, role),
    )
    .await
    .unwrap()
}

fn session_token(person: &Person) -> String {
    let mut session = portal::SessionData::fresh("synthetic-communications", person.role);
    session.person_id = Some(person.id);
    SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session)
}

impl Fixture {
    async fn new() -> Self {
        let db = ApplicationStore::uninitialized();
        let (firm, _) = seed_firm_with_new_brand(&db, "synthetic-communications").await;
        let project = seed_project_on_firm(&db, Some(firm), "Synthetic communications").await;
        let lawyer = person(&db, "lawyer@example.test", Role::Lawyer).await;
        let outsider = person(&db, "outsider@example.test", Role::Lawyer).await;
        let client = person(&db, "client@example.test", Role::Client).await;
        for participant in [&lawyer, &client] {
            store::projects::add_participation(
                &db,
                project.id,
                participant.id,
                participant.role.as_str(),
            )
            .await
            .unwrap();
        }
        let mut state = portal::test_support::app_state(db.clone()).await;
        state.policy = portal::policy::PolicyClient::embedded().unwrap();
        Self {
            db,
            app: portal::router(state),
            project,
            lawyer,
            outsider,
            client,
        }
    }

    async fn request(
        &self,
        person: &Person,
        method: Method,
        suffix: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        self.project_request(
            person,
            self.project.id,
            method,
            &format!("/communications{suffix}"),
            body,
        )
        .await
    }

    async fn project_request(
        &self,
        person: &Person,
        project: Uuid,
        method: Method,
        suffix: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let token = session_token(person);
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/app/api/projects/{project}{suffix}"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body)
    }

    async fn browser_get(&self, person: &Person, path: &str) -> (StatusCode, Vec<u8>) {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::get(path)
                    .header(
                        header::COOKIE,
                        format!("navigator_session={}", session_token(person)),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (status, bytes.to_vec())
    }

    async fn packet(&self, source: &str, subject: &str) -> Uuid {
        self.log(
            communications::channel::EMAIL_OUTBOUND,
            "outbound",
            source,
            subject,
        )
        .await
    }

    async fn log(&self, channel: &str, direction: &str, source: &str, subject: &str) -> Uuid {
        communications::ingest(
            &self.db,
            &IngestArgs {
                project_id: self.project.id,
                channel,
                direction,
                author_person_id: (direction == "outbound").then_some(self.lawyer.id),
                counterparty: Some(VENDOR),
                subject: Some(subject),
                body: "Synthetic correspondence",
                source_ref: Some(source),
                asset_id: None,
                occurred_at: OCCURRED,
            },
        )
        .await
        .unwrap()
        .communication_id
    }

    async fn inbound(&self, provider_message_id: &str) -> store::inbox::IngestedInbound {
        store::inbox::ingest_inbound_threaded(
            &self.db,
            &store::inbox::IngestInbound {
                firm_id: self.project.firm_id.unwrap(),
                project_id: Some(self.project.id),
                brand_key: Some(&self.project.brand),
                interaction_type: Some("message"),
                provider_post_id: None,
                parent_provider_message_id: None,
                visibility: Some("private"),
                channel: "email",
                provider_account: MAILBOX,
                provider_message_id,
                provider_thread_ref: Some("synthetic-vendor-thread"),
                external_address: VENDOR,
                external_name: None,
                subject: Some("Synthetic vendor correspondence"),
                body: "Synthetic reply",
                source_page: None,
                source_channel: Some("email"),
                matter_consent: false,
                promotional_opt_in: false,
                email_conversation_id: None,
                attachments: Vec::new(),
                occurred_at: OCCURRED,
                raw_storage_key: None,
            },
            &[],
        )
        .await
        .unwrap()
    }
}

async fn file_inbox_message(fixture: &Fixture, message_id: Uuid) -> Uuid {
    fixture
        .log(
            "email_inbound",
            "inbound",
            &format!("inbox:{message_id}"),
            "Filed vendor correspondence",
        )
        .await
}

async fn seed_receipt(pg: &PostgresDb, project: Uuid, provenance: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO asset
         (id, project_id, storage_key, content_type, byte_size, sha256_hex,
          kind, visibility, source_message_id, slug)
         VALUES ($1, $2, $3, 'application/pdf', 1, $4, 'receipt', 'internal', $5, $6)",
    )
    .bind(id)
    .bind(project)
    .bind(format!("synthetic/{id}"))
    .bind(model::documents::sha256_hex(id.as_bytes()))
    .bind(provenance)
    .bind(format!("blobs/costs/2026.12.01_receipt-{id}.pdf"))
    .execute(pg.pool())
    .await
    .unwrap();
    id
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The same packet must survive refusals, retries, and return evidence.
async fn mailing_proof_checks_both_sources_and_records_one_audited_task() {
    with_required_postgres(async {
        let f = Fixture::new().await;
        let pg = PostgresDb::application().await.unwrap();
        let packet = f
            .packet("eml:synthetic-packet", "Mail job: synthetic")
            .await;
        let other_email = f
            .packet("eml:synthetic-other", "Separate correspondence")
            .await;
        let received = f.inbound("synthetic-postage-reply").await;
        let vendor_communication = file_inbox_message(&f, received.message_id).await;
        let receipt = seed_receipt(&pg, f.project.id, &received.message_id.to_string()).await;
        let wrong_receipt = seed_receipt(&pg, f.project.id, "unrelated-message").await;
        let unattached = f
            .log(
                "email_inbound",
                "inbound",
                "gmail:unproven",
                "Synthetic unproven",
            )
            .await;
        let input = json!({
            "kind": "mailing_receipt",
            "article_number": "0".repeat(20),
            "mailed_on": "2026-12-01",
            "check_on": "2026-12-08",
            "receipt_message": vendor_communication,
            "document": receipt,
        });
        let route = format!("/{packet}/mailing-proof");
        for (actor, code) in [
            (&f.outsider, StatusCode::NOT_FOUND),
            (&f.client, StatusCode::FORBIDDEN),
        ] {
            let (status, body) = f.request(actor, Method::POST, &route, input.clone()).await;
            assert_eq!(status, code, "{body:#}");
        }
        let mut unrelated_asset = input.clone();
        unrelated_asset["document"] = json!(wrong_receipt);
        let mut unrelated_reply = input.clone();
        unrelated_reply["receipt_message"] = json!(unattached);
        let mut non_inbound = input.clone();
        non_inbound["receipt_message"] = json!(packet);
        let mut malformed_article = input.clone();
        malformed_article["article_number"] = json!("invalid");
        for (route, body, reason) in [
            (
                format!("/{other_email}/mailing-proof"),
                input.clone(),
                "sent mail packet",
            ),
            (route.clone(), unrelated_asset, "internal receipt document"),
            (
                route.clone(),
                unrelated_reply,
                "verified attachment provenance",
            ),
            (route.clone(), non_inbound, "file the vendor reply"),
            (route.clone(), malformed_article, "20 to 22 digits"),
        ] {
            let (status, body) = f.request(&f.lawyer, Method::POST, &route, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body:#}");
            assert!(body.to_string().contains(reason), "{body:#}");
        }
        assert!(store::tasks::list_for_project(&pg, f.project.id)
            .await
            .unwrap()
            .is_empty());

        let ((status, saved), (retry_status, second_result)) = tokio::join!(
            f.request(&f.lawyer, Method::POST, &route, input.clone()),
            f.request(&f.lawyer, Method::POST, &route, input.clone()),
        );
        assert_eq!(status, StatusCode::OK, "{saved:#}");
        assert_eq!(retry_status, StatusCode::OK, "{second_result:#}");
        assert_eq!(second_result, saved);
        let id: Uuid = serde_json::from_value(saved["communication"].clone()).unwrap();
        assert_eq!(saved["check_task"], json!(id));
        let mut contradictory = input.clone();
        contradictory["check_on"] = json!("2026-12-09");
        let (status, changed) = f
            .request(&f.lawyer, Method::POST, &route, contradictory)
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{changed:#}");
        assert!(
            changed.to_string().contains("different proof"),
            "{changed:#}"
        );

        let tasks = store::tasks::list_for_project(&pg, f.project.id)
            .await
            .unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, id);
        assert_eq!(tasks[0].due_on.unwrap().to_string(), "2026-12-08");
        let events = store::tasks::list_events(&pg, id).await.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].actor_person_id, f.lawyer.id);
        let note = communications::find(&f.db, f.project.id, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(note.asset_id, Some(receipt));
        assert_eq!(note.direction, "internal");
        assert!(note.body.contains(&packet.to_string()));

        for (kind, source, provenance, article) in [
            (
                "return_receipt",
                "eml:synthetic@vendor.test",
                "synthetic-vendor.test",
                '0',
            ),
            (
                "unclaimed",
                "eml:unclaimed@vendor.test",
                "unclaimed-vendor.test",
                '1',
            ),
        ] {
            let reply = f
                .log("email_inbound", "inbound", source, "Return proof")
                .await;
            let receipt = seed_receipt(&pg, f.project.id, provenance).await;
            let mut return_input = input.clone();
            return_input["kind"] = json!(kind);
            return_input["article_number"] = json!(article.to_string().repeat(20));
            return_input["check_on"] = Value::Null;
            return_input["receipt_message"] = json!(reply);
            return_input["document"] = json!(receipt);
            let (status, saved) = f
                .request(&f.lawyer, Method::POST, &route, return_input)
                .await;
            assert_eq!(status, StatusCode::OK, "{saved:#}");
            assert!(saved["check_task"].is_null(), "{saved:#}");
        }
        assert_eq!(
            store::tasks::list_for_project(&pg, f.project.id)
                .await
                .unwrap()
                .len(),
            1
        );
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Verify all three states and filters against one provider thread.
async fn thread_reads_distinguish_duplicate_filed_and_unfiled_messages() {
    with_required_postgres(async {
        let f = Fixture::new().await;
        let duplicate = f.inbound("provider-duplicate").await;
        let filed = f.inbound("provider-filed").await;
        let unfiled = f.inbound("provider-unfiled").await;
        assert_eq!(duplicate.conversation_id, filed.conversation_id);
        assert_eq!(duplicate.conversation_id, unfiled.conversation_id);
        let duplicate_copy = f
            .log(
                "email_inbound",
                "inbound",
                "gmail:inbox@example.test:provider-duplicate",
                "A second filing",
            )
            .await;
        f.log(
            "email_inbound",
            "inbound",
            "gmail:other@example.test:provider-filed",
            "Different mailbox",
        )
        .await;
        file_inbox_message(&f, duplicate.message_id).await;
        file_inbox_message(&f, filed.message_id).await;
        let retired_copy = file_inbox_message(&f, unfiled.message_id).await;
        communications::retire(f.project.id, retired_copy, f.lawyer.id, "Retired bad copy")
            .await
            .unwrap()
            .unwrap();
        f.packet("eml:standalone-packet", "Mail job: independent")
            .await;
        let pg = PostgresDb::application().await.unwrap();
        let attachment = seed_receipt(&pg, f.project.id, &unfiled.message_id.to_string()).await;
        store::inbox::link_message_assets(
            &f.db,
            f.project.firm_id.unwrap(),
            unfiled.message_id,
            &[store::inbox::IngestAttachment {
                asset_id: attachment,
                filename: "receipt.pdf".into(),
                sha256: model::documents::sha256_hex(attachment.as_bytes()),
            }],
        )
        .await
        .unwrap();
        let suffix = "?by_thread=true";
        let (forbidden, body) = f
            .request(&f.outsider, Method::GET, suffix, Value::Null)
            .await;
        assert_eq!(forbidden, StatusCode::NOT_FOUND, "{body:#}");
        let (status, body) = f.request(&f.lawyer, Method::GET, suffix, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body:#}");
        let unread: bool =
            sqlx::query_scalar("SELECT unread FROM inbox_conversation WHERE id = $1")
                .bind(duplicate.conversation_id)
                .fetch_one(pg.pool())
                .await
                .unwrap();
        assert!(
            unread,
            "grouped communication listing must leave the thread unread"
        );
        let groups = body.as_array().unwrap();
        assert!(groups
            .iter()
            .any(|group| group["conversation_id"].is_null()));
        let provider_group = groups
            .iter()
            .find(|group| group["conversation_id"] == json!(duplicate.conversation_id))
            .unwrap();
        let messages = provider_group["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3, "{messages:#?}");
        for (message_id, filing, copies) in [
            (duplicate.message_id, "duplicate", 2),
            (filed.message_id, "filed", 1),
            (unfiled.message_id, "unfiled", 0),
        ] {
            let message = messages
                .iter()
                .find(|value| value["message_id"] == json!(message_id))
                .unwrap();
            assert_eq!(message["filing"], filing, "{message:#}");
            assert_eq!(message["communications"].as_array().unwrap().len(), copies);
        }
        assert!(messages.iter().any(|value| value["communications"]
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["id"] == json!(duplicate_copy))));
        let filter =
            "?by_thread=true&unfiled=true&channel=email_inbound&direction=inbound&attachments=true";
        let (status, body) = f.request(&f.lawyer, Method::GET, filter, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body:#}");
        assert_eq!(body.as_array().unwrap().len(), 1);
        assert_eq!(body[0]["messages"].as_array().unwrap().len(), 1);
        assert_eq!(
            body[0]["messages"][0]["message_id"],
            json!(unfiled.message_id)
        );
        let (status, body) = f
            .request(
                &f.lawyer,
                Method::GET,
                "?by_thread=true&unfiled=true&direction=outbound",
                Value::Null,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body:#}");
        assert_eq!(body, json!([]));
    })
    .await;
}

#[tokio::test]
async fn call_preview_requires_participation_and_explicit_recording_consent() {
    with_required_postgres(async {
        let f = Fixture::new().await;
        let lawyer_phone = format!("+1555555{:04}", 100);
        let client_phone = format!("+1555555{:04}", 101);
        let suffix = "/call-preview";
        let input = json!({"person_email": f.client.email});
        for (actor, code) in [
            (&f.outsider, StatusCode::NOT_FOUND),
            (&f.client, StatusCode::FORBIDDEN),
        ] {
            let (status, body) = f.request(actor, Method::POST, suffix, input.clone()).await;
            assert_eq!(status, code, "{body:#}");
        }
        let (status, body) = f
            .request(&f.lawyer, Method::POST, suffix, input.clone())
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body:#}");
        assert!(body.to_string().contains("your Person record"), "{body:#}");
        store::persons::set_phone(&f.db, f.lawyer.id, Some(&lawyer_phone))
            .await
            .unwrap();
        let (status, body) = f
            .request(&f.lawyer, Method::POST, suffix, input.clone())
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body:#}");
        assert!(
            body.to_string().contains("selected Person has no phone"),
            "{body:#}"
        );
        store::persons::set_phone(&f.db, f.client.id, Some(&client_phone))
            .await
            .unwrap();

        for request in [
            json!({"to": lawyer_phone}),
            json!({"person_email": f.client.email, "to": lawyer_phone}),
            json!({"to": client_phone, "record": true}),
        ] {
            let (status, body) = f.request(&f.lawyer, Method::POST, suffix, request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body:#}");
        }
        for email in [f.outsider.email.as_str(), "absent@example.test"] {
            let (status, body) = f
                .request(
                    &f.lawyer,
                    Method::POST,
                    suffix,
                    json!({"person_email": email}),
                )
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{body:#}");
        }
        let (status, preview) = f.request(&f.lawyer, Method::POST, suffix, input).await;
        assert_eq!(status, StatusCode::OK, "{preview:#}");
        assert_eq!(
            preview,
            json!({
                "bridge_to_lawyer": lawyer_phone,
                "destination": client_phone,
                "state": "preview",
                "record": false,
            })
        );
        let (status, recorded) = f
            .request(
                &f.lawyer,
                Method::POST,
                suffix,
                json!({"to": client_phone, "record": true, "confirm_consent": true}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{recorded:#}");
        assert_eq!(recorded["record"], true);
        assert!(communications::for_project(&f.db, f.project.id)
            .await
            .unwrap()
            .is_empty());
    })
    .await;
}

async fn deliver_original_copy(
    db: &ApplicationStore,
    recipient: &Person,
    project: &Project,
) -> Uuid {
    let firm_id = project.firm_id.unwrap();
    store::firms::add_membership(
        db,
        &store::firms::NewPersonFirmRole {
            person_id: recipient.id,
            firm_id,
            membership: store::firms::FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .unwrap();
    store::persons::set_email_confirmed(db, recipient.id, true)
        .await
        .unwrap();
    assert!(store::persons::set_admitted(db, recipient.id, true)
        .await
        .unwrap()
        .is_some());
    let mailbox = store::inbox::mailboxes::ensure_personal_mailbox(
        db,
        recipient.id,
        firm_id,
        &recipient.email,
    )
    .await
    .unwrap();
    store::inbox::ingest_mailbox(
        db,
        &store::inbox::IngestInbound {
            firm_id,
            project_id: Some(project.id),
            brand_key: Some(&project.brand),
            interaction_type: Some("message"),
            provider_post_id: None,
            parent_provider_message_id: None,
            visibility: Some("private"),
            channel: store::inbox::channel::EMAIL,
            provider_account: &mailbox.address,
            provider_message_id: "notice@example.test",
            provider_thread_ref: Some("synthetic-notice-thread"),
            external_address: "sender@example.test",
            external_name: None,
            subject: Some("Synthetic notice"),
            body: "Synthetic original.",
            source_page: None,
            source_channel: Some(store::inbox::channel::EMAIL),
            matter_consent: false,
            promotional_opt_in: false,
            email_conversation_id: None,
            attachments: Vec::new(),
            occurred_at: OCCURRED,
            raw_storage_key: None,
        },
        mailbox.id,
        None,
        &[],
    )
    .await
    .unwrap()
    .conversation_id
}

async fn assert_original_isolation(
    f: &Fixture,
    actor: &Person,
    visible: (&Project, &str, Uuid),
    private: (&Project, &str, Uuid),
    raw: &[u8],
) {
    let (project, asset, conversation) = visible;
    let (other_project, other_asset, other_conversation) = private;
    let download = |matter: &Project, asset: &str| {
        format!("/app/projects/{}/documents/{asset}/download", matter.code)
    };
    let (status, bytes) = f.browser_get(actor, &download(project, asset)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, raw);
    for path in [
        download(other_project, other_asset),
        download(project, other_asset),
    ] {
        let (status, body) = f.browser_get(actor, &path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        let body = String::from_utf8(body).unwrap();
        assert!(!body.contains(other_asset));
        assert!(!body.contains(&other_project.code));
        assert!(!body.contains(&other_project.id.to_string()));
    }

    // Exercise the same scoped search the Inbox page uses with both copies present.
    let search = |query| {
        store::inbox::intake_page(
            &f.db,
            actor.id,
            store::inbox::IntakeFilters {
                search: Some(query),
                ..Default::default()
            },
            0,
            10,
        )
    };
    let page = search("Synthetic notice").await.unwrap();
    assert_eq!(page.total, 1);
    let [row] = page.rows.as_slice() else {
        panic!("expected one matching Conversation");
    };
    assert_eq!(row.id, conversation);
    assert_ne!(row.id, other_conversation);
    assert_eq!(row.project_id, Some(project.id));
    assert!(!row.assignee.contains(&other_project.name));
    assert_eq!(search("Unrelated search").await.unwrap().total, 0);
}

async fn assert_independent_inbox_copies(
    f: &Fixture,
    second: &Project,
    source_first: &str,
    source_second: &str,
    raw: &[u8],
) {
    let first_inbox = deliver_original_copy(&f.db, &f.lawyer, &f.project).await;
    let second_inbox = deliver_original_copy(&f.db, &f.outsider, second).await;
    assert_ne!(first_inbox, second_inbox);
    let first = (&f.project, source_first, first_inbox);
    let second = (second, source_second, second_inbox);
    assert_original_isolation(f, &f.lawyer, first, second, raw).await;
    assert_original_isolation(f, &f.outsider, second, first, raw).await;
}

#[tokio::test]
async fn a_project_mail_original_replays_independently_after_a_second_filing_is_interrupted() {
    with_required_postgres(async {
        let f = Fixture::new().await;
        let second =
            seed_project_on_firm(&f.db, f.project.firm_id, "Synthetic second filing").await;
        store::projects::add_participation(&f.db, second.id, f.outsider.id, "lawyer")
            .await
            .unwrap();
        let raw = concat!(
            "From: sender@example.test\r\nTo: inbox@example.test\r\n",
            "Date: Tue, 01 Dec 2026 18:00:00 +0000\r\n",
            "Message-ID: <notice@example.test>\r\nSubject: Synthetic notice\r\n",
            "\r\nSynthetic original.\r\n",
        )
        .as_bytes();
        let content = json!({
            "filename": "2026.12.01_notice.eml",
            "slug": "mail/2026.12.01_notice.eml",
            "content_base64": base64::engine::general_purpose::STANDARD.encode(raw),
            "content_type": "message/rfc822",
            "kind": "letter",
        });
        let upload = async |person: &Person, project: Uuid| {
            let (status, pointer) = f
                .project_request(person, project, Method::POST, "/documents", content.clone())
                .await;
            assert!(
                status == StatusCode::CREATED || status == StatusCode::OK,
                "{pointer:#}"
            );
            pointer["current_version"]["asset_id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let file = async |person: &Person, project: Uuid, source: &str| {
            f.project_request(
                person,
                project,
                Method::POST,
                "/mail/eml",
                json!({
                    "source_document":source,
                    "source_ref":"eml:notice@example.test",
                    "from":"sender@example.test",
                    "to":"inbox@example.test",
                    "subject":"Synthetic notice",
                    "text_body":"Synthetic original.",
                    "occurred_at":OCCURRED,
                }),
            )
            .await
        };
        let source_first = upload(&f.lawyer, f.project.id).await;
        let (status, first) = file(&f.lawyer, f.project.id, &source_first).await;
        assert_eq!(status, StatusCode::CREATED, "{first:#}");
        let source_second = upload(&f.outsider, second.id).await;
        assert_ne!(source_first, source_second);
        let (status, refused) = file(&f.outsider, second.id, &source_first).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused:#}");
        assert_eq!(refused["error"], "source_document_not_on_matter");
        assert!(!refused.to_string().contains(&f.project.id.to_string()));
        assert_eq!(source_second, upload(&f.outsider, second.id).await);
        let (status, second_receipt) = file(&f.outsider, second.id, &source_second).await;
        assert_eq!(status, StatusCode::CREATED, "{second_receipt:#}");
        assert_ne!(
            first["communication_id"],
            second_receipt["communication_id"]
        );
        let (status, replay) = file(&f.outsider, second.id, &source_second).await;
        assert_eq!(status, StatusCode::OK, "{replay:#}");
        assert_eq!(replay["deduped"], true);
        assert_eq!(
            replay["communication_id"],
            second_receipt["communication_id"]
        );
        for path in ["/documents", "/conversation"] {
            let (status, body) = f
                .project_request(&f.outsider, f.project.id, Method::GET, path, Value::Null)
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{body:#}");
            assert!(!body.to_string().contains(&f.project.id.to_string()));
            assert!(!body.to_string().contains(&source_first));
        }
        let (status, documents) = f
            .project_request(
                &f.outsider,
                second.id,
                Method::GET,
                "/documents",
                Value::Null,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let documents = documents.as_array().unwrap();
        assert!(documents.iter().any(|doc| doc["id"] == source_second));
        assert!(documents.iter().all(|doc| doc["id"] != source_first));
        assert_independent_inbox_copies(&f, &second, &source_first, &source_second, raw).await;
    })
    .await;
}

#[tokio::test]
async fn project_provider_ingest_exposes_one_integrity_pointer_after_replay() {
    with_required_postgres(async {
        let f = Fixture::new().await;
        let raw = concat!(
            "From: sender@example.test\r\nTo: inbox@example.test\r\n",
            "Date: Tue, 01 Dec 2026 18:00:00 +0000\r\n",
            "Message-ID: <notice@example.test>\r\nSubject: Synthetic notice\r\n",
            "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=synthetic-boundary\r\n\r\n",
            "--synthetic-boundary\r\nContent-Type: text/plain\r\n\r\nSynthetic notice.\r\n",
            "--synthetic-boundary\r\nContent-Type: text/plain; name=notice.txt\r\n",
            "Content-Disposition: attachment; filename=notice.txt\r\n\r\nSynthetic attachment.\r\n",
            "--synthetic-boundary--\r\n",
        );
        let input = json!({
            "raw": base64::engine::general_purpose::STANDARD.encode(raw),
            "provider_account": MAILBOX,
        });
        let file = || f.project_request(
            &f.lawyer, f.project.id, Method::POST, "/inbox-ingest", input.clone(),
        );
        let (status, first) = file().await;
        assert_eq!(status, StatusCode::CREATED, "{first:#}");
        let (status, replay) = file().await;
        assert_eq!(status, StatusCode::CREATED, "{replay:#}");
        assert_eq!(replay["deduped"], true);
        assert_eq!(replay["message_id"], first["message_id"]);
        let (status, inventory) = f.project_request(
            &f.lawyer, f.project.id, Method::GET, "/documents/integrity?deep=true", Value::Null,
        ).await;
        assert_eq!(status, StatusCode::OK, "{inventory:#}");
        let assets = inventory["assets"].as_array().unwrap();
        assert_eq!(assets.len(), 1, "{inventory:#}");
        assert!(assets[0]["slug"].as_str().unwrap().starts_with("mail/inbox/"));
    }).await;
}

#[tokio::test]
async fn mail_from_the_firm_files_outbound_with_or_without_the_gmail_label() {
    with_required_postgres(async {
        let f = Fixture::new().await;
        store::persons::add_alias(&f.db, f.lawyer.id, "alias@second-firm.example.test")
            .await
            .unwrap();
        store::brands::set_website_url(
            &f.db,
            Role::Owner,
            store::brands::find_by_key(&f.db, "synthetic-communications")
                .await
                .unwrap()
                .unwrap()
                .id,
            Some("https://firm-brand.example.test"),
        )
        .await
        .unwrap();
        let direction = async |from: &str, gmail_sent: Option<bool>| {
            let raw = format!(
                "From: {from}\r\nTo: client@example.test\r\nDate: Tue, 01 Dec 2026 10:00:00 -0800\r\n\
                 Message-ID: <synthetic@example.test>\r\nSubject: Update\r\n\r\nSynthetic update.\r\n"
            );
            let mut body = json!({
                "raw_base64": base64::engine::general_purpose::STANDARD.encode(raw),
                "dry_run": true,
            });
            if let Some(sent) = gmail_sent {
                body["gmail_message_id"] = json!("18fa3bc2d4e5f6a7");
                body["gmail_sent"] = json!(sent);
                body["mailbox"] = json!("lawyer@example.test");
            }
            let (status, receipt) = f
                .project_request(&f.lawyer, f.project.id, Method::POST, "/mail/eml", body)
                .await;
            assert_eq!(status, StatusCode::OK, "{receipt:#}");
            receipt["direction"].as_str().unwrap().to_owned()
        };
        for (from, gmail_sent, expected) in [
            ("Lawyer <lawyer@example.test>", None, "outbound"),
            ("Lawyer <alias@second-firm.example.test>", None, "outbound"),
            ("Firm <desk@firm-brand.example.test>", None, "outbound"),
            ("Client <client@example.test>", None, "inbound"),
            ("Colleague <outsider@example.test>", None, "inbound"),
            ("Firm <desk@firm-brand.example.test>", Some(false), "outbound"),
            ("Client <client@example.test>", Some(false), "inbound"),
            ("Client <client@example.test>", Some(true), "outbound"),
        ] {
            assert_eq!(direction(from, gmail_sent).await, expected, "{from} {gmail_sent:?}");
        }

        let (status, reference) = f
            .project_request(
                &f.lawyer,
                f.project.id,
                Method::POST,
                "/mail/eml",
                json!({
                    "source_document": Uuid::now_v7(),
                    "source_ref": "eml:reference@example.test",
                    "from": "Firm <desk@firm-brand.example.test>",
                    "to": "client@example.test",
                    "text_body": "Synthetic update.",
                    "occurred_at": OCCURRED,
                    "dry_run": true,
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{reference:#}");
        assert_eq!(reference["direction"], "outbound");
    })
    .await;
}

#[tokio::test]
async fn a_colleagues_email_files_outbound_from_any_firm_mailbox() {
    with_required_postgres(async {
        let f = Fixture::new().await;
        let colleague = person(&f.db, "colleague@second-firm.example.test", Role::Lawyer).await;
        store::persons::add_alias(&f.db, colleague.id, "alias@second-firm.example.test")
            .await
            .unwrap();
        for member in [&f.lawyer, &colleague] {
            store::firms::add_membership(
                &f.db,
                &store::firms::NewPersonFirmRole {
                    person_id: member.id,
                    firm_id: f.project.firm_id.unwrap(),
                    membership: store::firms::FirmMembership::Lawyer,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
        }
        // Files one mailbox's copy the way `mail parse` does: the original
        // first, then the Communication that refers to it.
        let file = async |name: &str, from: &str, to: &str, cc: &str, copy: (&str, &str, bool)| {
            let (mailbox, gmail_id, sent) = copy;
            let raw = format!("Delivered-To: {mailbox}\r\nFrom: {from}\r\nTo: {to}\r\nCc: {cc}\r\n\r\nSynthetic.\r\n");
            let (status, source) = f
                .project_request(&f.lawyer, f.project.id, Method::POST, "/documents", json!({
                    "filename": "source.eml",
                    "slug": format!("mail/{name}/source.eml"),
                    "content_base64": base64::engine::general_purpose::STANDARD.encode(raw),
                    "content_type": "message/rfc822",
                    "kind": "letter",
                }))
                .await;
            assert!(status.is_success(), "{source:#}");
            let (status, receipt) = f
                .project_request(&f.lawyer, f.project.id, Method::POST, "/mail/eml", json!({
                    "source_document": source["current_version"]["asset_id"],
                    "source_ref": format!("eml:{name}@example.test"),
                    "from": from, "to": to, "cc": cc,
                    "subject": "Synthetic update",
                    "text_body": "Synthetic.",
                    "occurred_at": OCCURRED,
                    "mailbox": mailbox,
                    "gmail_message_id": gmail_id,
                    "gmail_sent": sent,
                }))
                .await;
            assert!(status.is_success(), "{receipt:#}");
            receipt
        };
        let stored = async |receipt: &Value| {
            communications::for_project(&f.db, f.project.id)
                .await
                .unwrap()
                .into_iter()
                .find(|row| receipt["communication_id"] == row.id.to_string())
                .unwrap()
        };
        let own = "lawyer@example.test";
        let theirs = "colleague@second-firm.example.test";
        let client = "Client <client@example.test>";

        // The colleague's email to the client, from the copy the filing
        // lawyer received by Cc, then from the colleague's own sent copy.
        let copied = file("update", theirs, client, own, (own, "18fa3bc2d4e5f6a7", false)).await;
        assert_eq!(copied["direction"], "outbound");
        let sent = file("update", theirs, client, own, (theirs, "28fa3bc2d4e5f6a7", true)).await;
        assert_eq!(sent["deduped"], true, "{sent:#}");
        assert_eq!(sent["direction"], "outbound");
        assert_eq!(sent["communication_id"], copied["communication_id"]);
        let row = stored(&copied).await;
        assert_eq!((row.channel.as_str(), row.direction.as_str()), ("email_outbound", "outbound"));
        assert_eq!(row.counterparty.as_deref(), Some(client));

        // An alias speaks for the Firm, and the counterparty is the
        // recipient outside it, wherever the message names them.
        let alias = "Colleague <alias@second-firm.example.test>";
        let to_us = file("cc", alias, own, client, (own, "38fa3bc2d4e5f6a7", false)).await;
        assert_eq!(to_us["direction"], "outbound");
        assert_eq!(stored(&to_us).await.counterparty.as_deref(), Some(client));

        let reply = file("reply", client, theirs, own, (own, "48fa3bc2d4e5f6a7", false)).await;
        assert_eq!(reply["direction"], "inbound");
        assert_eq!(stored(&reply).await.counterparty.as_deref(), Some(client));

        // Mail between Firm addresses is nobody's client correspondence,
        // from either side's copy.
        let internal = file("internal", theirs, own, "", (own, "58fa3bc2d4e5f6a7", false)).await;
        assert_eq!(internal["direction"], "internal");
        let again = file("internal", theirs, own, "", (theirs, "68fa3bc2d4e5f6a7", true)).await;
        assert_eq!((&again["deduped"], &again["direction"]), (&json!(true), &json!("internal")));
        let visible = communications::for_project_client_visible(&f.db, f.project.id).await.unwrap();
        assert_eq!(visible.len(), 3);
        assert!(visible.iter().all(|row| internal["communication_id"] != row.id.to_string()));
    })
    .await;
}

#[tokio::test]
async fn a_raw_message_files_its_attachment_under_a_dated_slug_with_its_extension() {
    with_required_postgres(async {
        let f = Fixture::new().await;
        let raw = concat!(
            "From: sender@example.test\r\nTo: inbox@example.test\r\n",
            "Date: Tue, 01 Dec 2026 18:00:00 +0000\r\n",
            "Message-ID: <attachment@example.test>\r\nSubject: Synthetic letter\r\n",
            "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=synthetic-boundary\r\n\r\n",
            "--synthetic-boundary\r\nContent-Type: text/plain\r\n\r\nSynthetic letter.\r\n",
            "--synthetic-boundary\r\nContent-Type: text/plain; name=\"Letter Copy.txt\"\r\n",
            "Content-Disposition: attachment; filename=\"Letter Copy.txt\"\r\n\r\nSynthetic attachment.\r\n",
            "--synthetic-boundary--\r\n",
        );
        let input = json!({
            "raw_base64": base64::engine::general_purpose::STANDARD.encode(raw),
            "kind": "letter",
        });
        let file = || f.project_request(&f.lawyer, f.project.id, Method::POST, "/mail/eml", input.clone());
        let (status, first) = file().await;
        assert_eq!(status, StatusCode::CREATED, "{first:#}");
        let slug = "mail/attachment-example.test/2026.12.01_letter-copy-0.txt";
        assert_eq!(first["filed"].as_array().map(Vec::len), Some(1), "{first:#}");
        let (status, replay) = file().await;
        assert!(status.is_success(), "{replay:#}");
        let (_, inventory) = f.project_request(
            &f.lawyer, f.project.id, Method::GET, "/documents/integrity", Value::Null,
        ).await;
        let slugs: Vec<_> = inventory["assets"].as_array().unwrap().iter()
            .filter_map(|asset| asset["slug"].as_str())
            .filter(|held| held.starts_with("mail/attachment"))
            .collect();
        assert_eq!(slugs, vec![slug], "{inventory:#}");

        // A part an earlier filing holds under the bare index slug keeps it.
        let legacy = raw
            .replace("attachment@example.test", "legacy@example.test")
            .replace("Letter Copy.txt", "Legacy.txt")
            .replace("Synthetic attachment.", "Synthetic legacy.");
        let file_legacy = || f.project_request(&f.lawyer, f.project.id, Method::POST, "/mail/eml", json!({
            "raw_base64": base64::engine::general_purpose::STANDARD.encode(&legacy),
            "kind": "letter",
        }));
        let (status, held) = file_legacy().await;
        assert_eq!(status, StatusCode::CREATED, "{held:#}");
        let bare = "mail/legacy-example.test/0";
        let pg = PostgresDb::application().await.unwrap();
        sqlx::query("UPDATE asset SET slug=$1 WHERE project_id=$2 AND slug LIKE 'mail/legacy-example.test/%'")
            .bind(bare).bind(f.project.id).execute(pg.pool()).await.unwrap();
        let (status, refiled) = file_legacy().await;
        assert!(status.is_success(), "{refiled:#}");
        let (_, inventory) = f.project_request(
            &f.lawyer, f.project.id, Method::GET, "/documents/integrity", Value::Null,
        ).await;
        let slugs: Vec<_> = inventory["assets"].as_array().unwrap().iter()
            .filter_map(|asset| asset["slug"].as_str())
            .filter(|held| held.starts_with("mail/legacy"))
            .collect();
        assert_eq!(slugs, vec![bare], "{inventory:#}");
    }).await;
}
