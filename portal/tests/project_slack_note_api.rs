//! Mounted Project Slack operations with embedded authorization and synthetic providers.

use std::sync::Arc;

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    Router,
};
use portal::{
    integrations::{IntegrationError, IntegrationProviders},
    session::{DocumentScope, SessionScope, SessionSource, SessionStore},
    SessionData,
};
use serde_json::{json, Value};
use store::{
    application_store::ApplicationStore,
    firms::{FirmMembership, NewPersonFirmRole},
    persons::{NewPerson, Role},
    projects::Project,
    test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_required_postgres},
};
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::{
    matchers::{body_partial_json, method, path, query_param},
    Mock, MockServer, ResponseTemplate,
};

const CHANNEL: &str = "G123PRIVATE";
const TIMESTAMP: &str = "42.000001";
const PERMALINK: &str = "https://example.slack.com/archives/G123PRIVATE/p42000001";

struct SlackProvider {
    project: Uuid,
    client: Arc<dyn cloud::SlackService>,
}

#[async_trait::async_trait]
impl IntegrationProviders for SlackProvider {
    async fn notion(
        &self,
        _: &ApplicationStore,
        _: Uuid,
    ) -> Result<Arc<dyn cloud::NotionService>, IntegrationError> {
        Err(IntegrationError::CredentialMissing)
    }

    async fn slack(
        &self,
        _: &ApplicationStore,
        project: Uuid,
    ) -> Result<Arc<dyn cloud::SlackService>, IntegrationError> {
        assert_eq!(project, self.project);
        Ok(self.client.clone())
    }
}

struct Fixture {
    app: Router,
    db: ApplicationStore,
    project: Project,
    firm: Uuid,
    lawyer: Uuid,
}

impl Fixture {
    async fn new(slack: Option<&MockServer>) -> Self {
        let db = ApplicationStore::uninitialized();
        let (firm, _) = seed_firm_with_new_brand(&db, "synthetic-slack-notes").await;
        let project = seed_project_on_firm(&db, Some(firm), "Synthetic Slack notes").await;
        let lawyer = make_person(&db, "lawyer", Role::Lawyer).await;
        add_lawyer(&db, lawyer, firm).await;
        store::projects::add_participation(&db, project.id, lawyer, "lawyer")
            .await
            .unwrap();
        let mut state = portal::test_support::app_state(db.clone()).await;
        if let Some(slack) = slack {
            state.integration_providers = Arc::new(SlackProvider {
                project: project.id,
                client: Arc::new(cloud::slack::SlackClient::with_base_url(
                    "synthetic-slack-fixture",
                    slack.uri(),
                )),
            });
        }
        state.policy = portal::policy::PolicyClient::embedded().unwrap();
        Self {
            db,
            app: portal::router(state),
            project,
            firm,
            lawyer,
        }
    }

    async fn set_channel(&self) {
        store::projects::set_internal_slack_channel_id(&self.db, self.project.id, CHANNEL)
            .await
            .unwrap()
            .unwrap();
    }

    async fn post(&self, actor: &SessionData, request_id: Uuid, body: &str) -> (StatusCode, Value) {
        let token = SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(actor);
        let response = self
            .app
            .clone()
            .oneshot(
                Request::post(format!(
                    "/app/api/projects/{}/communications/slack-note",
                    self.project.id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"request_id": request_id, "body": body}).to_string(),
                ))
                .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn key(&self, request_id: Uuid) -> String {
        model::documents::sha256_hex(
            format!("{}/{}/{}", self.project.id, self.lawyer, request_id).as_bytes(),
        )
    }
}

async fn make_person(db: &ApplicationStore, label: &str, role: Role) -> Uuid {
    store::persons::create(
        db,
        &NewPerson::with_role(
            "Synthetic participant",
            format!("{label}@example.test"),
            role,
        ),
    )
    .await
    .unwrap()
    .id
}

async fn add_lawyer(db: &ApplicationStore, person: Uuid, firm: Uuid) {
    store::firms::add_membership(
        db,
        &NewPersonFirmRole {
            person_id: person,
            firm_id: firm,
            membership: FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .unwrap();
}

fn session(person: Option<Uuid>, role: Role) -> SessionData {
    let mut session = SessionData::fresh("synthetic-slack-note", role);
    session.person_id = person;
    session.source = SessionSource::Cli;
    session
}

#[tokio::test]
async fn private_notes_require_the_current_firm_and_project_participation() {
    with_required_postgres(async {
        let f = Fixture::new(None).await;
        let (other_firm, _) = seed_firm_with_new_brand(&f.db, "other-slack-note-firm").await;
        let other = make_person(&f.db, "other-lawyer", Role::Lawyer).await;
        add_lawyer(&f.db, other, other_firm).await;
        store::projects::add_participation(&f.db, f.project.id, other, "lawyer")
            .await
            .unwrap();
        let unassigned = make_person(&f.db, "unassigned-lawyer", Role::Lawyer).await;
        add_lawyer(&f.db, unassigned, f.firm).await;
        let client = make_person(&f.db, "client", Role::Client).await;
        store::projects::add_participation(&f.db, f.project.id, client, "client")
            .await
            .unwrap();

        for (actor, expected) in [
            (session(None, Role::Lawyer), StatusCode::UNAUTHORIZED),
            (session(Some(other), Role::Lawyer), StatusCode::NOT_FOUND),
            (
                session(Some(unassigned), Role::Lawyer),
                StatusCode::NOT_FOUND,
            ),
            (session(Some(client), Role::Client), StatusCode::FORBIDDEN),
        ] {
            let (status, body) = f.post(&actor, Uuid::new_v4(), "Private note").await;
            assert_eq!(status, expected, "{body}");
        }
        let mut ci = session(Some(f.lawyer), Role::Lawyer);
        ci.source = SessionSource::Ci;
        ci.scope = Some(SessionScope::Document(DocumentScope {
            project_id: f.project.id,
            project_code: f.project.code.clone(),
        }));
        assert_eq!(
            f.post(&ci, Uuid::new_v4(), "Private note").await.0,
            StatusCode::FORBIDDEN
        );

        let actor = session(Some(f.lawyer), Role::Lawyer);
        let (status, body) = f.post(&actor, Uuid::nil(), " ").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["message"].as_str().unwrap().contains("request ID"));
        let request_id = Uuid::new_v4();
        let key = f.key(request_id);
        let running = store::project_slack::try_lock_note(&f.db, &key)
            .await
            .unwrap()
            .unwrap();
        let (status, body) = f.post(&actor, request_id, "Private note").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["message"].as_str().unwrap().contains("in progress"));
        running.finish().await.unwrap();

        let (status, body) = f.post(&actor, request_id, "Private note").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("no recorded private Slack channel"),
            "{body}"
        );
        f.set_channel().await;
        let (status, body) = f.post(&actor, request_id, "Private note").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("connect the Project Firm"),
            "{body}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_shared_or_replaced_provider_channel_is_refused_before_posting() {
    with_required_postgres(async {
        let slack = MockServer::start().await;
        let f = Fixture::new(Some(&slack)).await;
        f.set_channel().await;
        let actor = session(Some(f.lawyer), Role::Lawyer);
        for (channel, shared) in [(CHANNEL, true), ("G123OTHER", false)] {
            Mock::given(method("GET"))
                .and(path("/conversations.info"))
                .and(query_param("channel", CHANNEL))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "ok": true, "channel": {
                        "id": channel, "name": "synthetic-private-note", "is_private": true,
                        "is_shared": shared
                    }
                })))
                .up_to_n_times(1)
                .expect(1)
                .mount(&slack)
                .await;
            let (status, body) = f.post(&actor, Uuid::new_v4(), "Private note").await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("private, and unshared"),
                "{body}"
            );
        }
        let requests = slack.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests
            .iter()
            .all(|r| r.url.path() == "/conversations.info"));
    })
    .await;
}

async fn mock_note_delivery(slack: &MockServer, key: &str) {
    let metadata = json!({
        "event_type": "navigator_project_note", "event_payload": {"key": key}
    });
    Mock::given(method("GET"))
        .and(path("/conversations.info"))
        .and(query_param("channel", CHANNEL))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "channel": {
                "id": CHANNEL, "name": "synthetic-private-note", "is_private": true
            }
        })))
        .expect(4)
        .mount(slack)
        .await;
    let history = || {
        Mock::given(method("GET"))
            .and(path("/conversations.history"))
            .and(query_param("channel", CHANNEL))
    };
    history()
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "messages": []})))
        .up_to_n_times(1)
        .expect(1)
        .mount(slack)
        .await;
    history()
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "messages": [{
                "ts": TIMESTAMP, "text": "Private &lt;note&gt;", "metadata": metadata
            }]
        })))
        .expect(3)
        .mount(slack)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat.postMessage"))
        .and(body_partial_json(json!({
            "channel": CHANNEL, "text": "Private &lt;note&gt;", "metadata": metadata,
            "mrkdwn": false, "unfurl_links": false
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"ok": true, "ts": TIMESTAMP})),
        )
        .expect(1)
        .mount(slack)
        .await;
    let permalink = || {
        Mock::given(method("GET"))
            .and(path("/chat.getPermalink"))
            .and(query_param("channel", CHANNEL))
            .and(query_param("message_ts", TIMESTAMP))
    };
    permalink()
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .expect(1)
        .mount(slack)
        .await;
    permalink()
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "channel": CHANNEL, "permalink": PERMALINK
        })))
        .expect(2)
        .mount(slack)
        .await;
}

#[tokio::test]
async fn an_interrupted_slack_receipt_retries_by_delivery_key_without_reposting() {
    with_required_postgres(async {
        let slack = MockServer::start().await;
        let f = Fixture::new(Some(&slack)).await;
        f.set_channel().await;
        let actor = session(Some(f.lawyer), Role::Lawyer);
        let request_id = Uuid::new_v4();
        mock_note_delivery(&slack, &f.key(request_id)).await;

        let (status, body) = f.post(&actor, request_id, " Private <note> ").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["message"]
            .as_str()
            .unwrap()
            .contains("could not verify"));
        let (status, receipt) = f.post(&actor, request_id, "Private <note>").await;
        assert_eq!(status, StatusCode::OK, "{receipt}");
        assert_eq!(receipt["message_ts"], TIMESTAMP);
        assert_eq!(receipt["permalink"], PERMALINK);
        assert_eq!(
            f.post(&actor, request_id, "Private <note>").await,
            (StatusCode::OK, receipt)
        );
        let (status, body) = f.post(&actor, request_id, "Changed note").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["message"].as_str().unwrap().contains("different text"));
        slack.verify().await;
    })
    .await;
}

async fn archive_outcome(app: &Router, code: &str, admin: Uuid, dry_run: bool) -> Value {
    let request = Request::post("/app/api/integrations/slack/lifecycle")
        .header(
            header::AUTHORIZATION,
            portal::test_support::bearer_header_with_person(Role::Admin, admin),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"project_code":code,"archive_only":true,"dry_run":dry_run}).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    let report: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(report["results"].as_array().unwrap().len(), 1);
    report["results"][0]["outcome"].clone()
}

#[tokio::test]
async fn explicit_archive_protects_active_links_and_records_only_the_applied_change() {
    use cloud::SlackService;
    use store::projects::{self, Transition};

    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, admin) = seed_firm_with_new_brand(&db, "synthetic-slack-archive").await;
        let retired = seed_project_on_firm(&db, Some(firm), "Synthetic archived Project").await;
        let active = seed_project_on_firm(&db, Some(firm), "Synthetic open Project").await;
        projects::add_participation(&db, retired.id, admin, "lawyer")
            .await
            .unwrap();
        let provider = Arc::new(portal::integrations::FakeIntegrations::new());
        let channel = provider
            .slack
            .create_private_channel("navigator-synthetic-archive")
            .await
            .unwrap();
        for project in [&retired, &active] {
            projects::set_internal_slack_channel_id(&db, project.id, &channel.id)
                .await
                .unwrap()
                .unwrap();
        }
        projects::transition_project(&db, retired.id, Transition::Archive, None)
            .await
            .unwrap();
        let mut state = portal::test_support::app_state(db.clone()).await;
        state.integration_providers = provider.clone();
        state.policy = portal::policy::PolicyClient::embedded().unwrap();
        let app = portal::router(state);
        assert_eq!(
            archive_outcome(&app, &retired.code, admin, false).await,
            "active_project_protected"
        );
        assert_eq!(provider.slack_calls(), 0);
        projects::transition_project(&db, active.id, Transition::Archive, None)
            .await
            .unwrap();

        assert_eq!(
            archive_outcome(&app, &retired.code, admin, true).await,
            "would_archive"
        );
        assert!(
            !provider
                .slack
                .get_channel(&channel.id)
                .await
                .unwrap()
                .unwrap()
                .is_archived
        );
        assert_eq!(
            archive_outcome(&app, &retired.code, admin, false).await,
            "archived"
        );
        assert_eq!(
            archive_outcome(&app, &retired.code, admin, false).await,
            "unchanged"
        );
        assert!(
            provider
                .slack
                .get_channel(&channel.id)
                .await
                .unwrap()
                .unwrap()
                .is_archived
        );

        let audit = store::relationship_logs::for_project(&db, retired.id)
            .await
            .unwrap();
        let changes: Vec<_> = audit
            .iter()
            .filter(|entry| entry.action == "slack_channel_archived")
            .collect();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].actor_person_id, Some(admin));
    })
    .await;
}
