use std::fmt::Write as _;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use portal::agent_router::{
    AgentRouter, ChatPricing, NullRouter, RoutedCall, RouterError, Step, TokenUsage, Turn,
};
use portal::policy::PolicyClient;
use portal::{AppState, SessionData, SessionSource, SessionStore};
use serde_json::{json, Value};
use store::application_store::ApplicationStore;
use store::assistant_turns::TurnKind;
use store::persons::Role;
use store::postgres::PostgresDb;
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn a_lawyers_chat_is_the_inbox_and_client_preview_keeps_chats_private() {
    use store::participation::{AddParticipantCommand, DriActor, DriRequest};
    use store::projects::DriSide;

    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let lawyer = person(&pg, Role::Lawyer).await;
        let client = person(&pg, Role::Client).await;
        let lawyer_session = session(lawyer, Role::Lawyer);
        let client_session = session(client, Role::Client);
        let (router, sessions) = router(Arc::new(NullRouter)).await;
        let db = ApplicationStore::uninitialized();
        let firm = store::firms::firm_id_for_brand_key(&db, "neon")
            .await
            .unwrap()
            .unwrap();
        let project =
            store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic preview").await;
        for (person_id, side) in [(lawyer, DriSide::Lawyer), (client, DriSide::Client)] {
            store::participation::add_participant(
                &db,
                &AddParticipantCommand {
                    project_id: project.id,
                    person_id,
                    dri: DriRequest::Designate(side),
                    actor: DriActor::System,
                },
            )
            .await
            .unwrap();
        }
        for retired in [
            "/app/chat",
            "/app/chat/0193c3f2-0000-7000-8000-000000000000",
        ] {
            let moved = send(&router, &sessions, &lawyer_session, retired, None).await;
            assert_eq!(moved.status(), StatusCode::PERMANENT_REDIRECT, "{retired}");
            assert_eq!(location(&moved), "/app/inbox");
        }
        let refused = send(
            &router,
            &sessions,
            &lawyer_session,
            "/portal/chat",
            Some(format!("_csrf={}", lawyer_session.csrf_token)),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        let clients_chat = new_chat(&router, &sessions, &client_session).await;
        let client_page = html(
            send(
                &router,
                &sessions,
                &client_session,
                "/app/client/chat",
                None,
            )
            .await,
        )
        .await;
        assert!(client_page.contains(&clients_chat));
        assert!(client_page.contains("Workspace Credit"));
        assert!(client_page.contains("/portal/mcp"));
        assert!(client_page.contains("Use Navigator in ChatGPT"));
        let preview = format!("/app/client/chat?as=client-dri&of={}", project.code);
        let response = send(&router, &sessions, &lawyer_session, &preview, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let page = html(response).await;
        assert!(page.contains("Viewing as the Client DRI"));
        assert!(page.contains("so a preview does not show them."));
        assert!(!page.contains("Start a chat"));
        assert!(!page.contains(&clients_chat));
    })
    .await;
}

#[tokio::test]
async fn matter_workspace_redirects_to_a_private_narrowed_chat_with_the_daybridge_skill() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let client = person(&pg, Role::Client).await;
        let owner = session(client, Role::Client);
        let outsider = session(person(&pg, Role::Client).await, Role::Client);
        let (router, sessions) = router(Arc::new(DaybridgeSkill)).await;
        fund_client(&pg, client).await;
        let db = ApplicationStore::uninitialized();
        let firm = store::firms::firm_id_for_brand_key(&db, "neon")
            .await
            .unwrap()
            .unwrap();
        let project =
            store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic divorce").await;
        sqlx::query("UPDATE project SET brand='daybridge' WHERE id=$1")
            .bind(project.id)
            .execute(pg.pool())
            .await
            .unwrap();
        store::participation::add_participant(
            &db,
            &store::participation::AddParticipantCommand {
                project_id: project.id,
                person_id: client,
                dri: store::participation::DriRequest::Unchanged,
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
        let path = format!("/portal/projects/{}/workspace", project.code);
        let denied = send_on(&router, &sessions, &outsider, DAYBRIDGE, &path, None).await;
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);
        let response = send_on(&router, &sessions, &owner, DAYBRIDGE, &path, None).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let href = location(&response).to_owned();
        let opened = store::assistant_chat::get_for(&pg, client, chat_id(&href))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(opened.project_id, Some(project.id));
        let replay = send_on(&router, &sessions, &owner, DAYBRIDGE, &path, None).await;
        assert_eq!(location(&replay), href);
        let response = send_on(
            &router,
            &sessions,
            &owner,
            DAYBRIDGE,
            &format!("{href}/turns"),
            Some(prompt_form(&owner, "Synthetic")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let page = html(send_on(&router, &sessions, &owner, DAYBRIDGE, &href, None).await).await;
        assert!(page.contains("Applied the Daybridge skill."));
    })
    .await;
}

const DAYBRIDGE: Option<&str> = Some("www.daybridgedivorce.com");

/// A client opens their own email thread from their workspace Inbox; a malformed, unknown, or someone
/// else's conversation is the same 404.
#[tokio::test]
async fn a_client_opens_only_their_own_inbox_thread() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let (router, sessions) = router(Arc::new(NoCompletion)).await;
        let db = ApplicationStore::uninitialized();
        let client = person(&pg, Role::Client).await;
        let stranger = person(&pg, Role::Client).await;
        let firm = store::firms::firm_id_for_brand_key(&db, "neon")
            .await
            .unwrap()
            .unwrap();
        let project =
            store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic thread").await;
        for participant in [client, stranger] {
            store::participation::add_participant(
                &db,
                &store::participation::AddParticipantCommand {
                    project_id: project.id,
                    person_id: participant,
                    dri: store::participation::DriRequest::Unchanged,
                    actor: store::participation::DriActor::System,
                },
            )
            .await
            .unwrap();
        }
        let conversation = store::inbox::ingest_inbound(
            &db,
            &store::inbox::IngestInbound {
                firm_id: firm,
                brand_key: None,
                interaction_type: None,
                provider_post_id: None,
                parent_provider_message_id: None,
                visibility: None,
                channel: store::inbox::channel::EMAIL,
                provider_account: "support@example.com",
                provider_message_id: "synthetic-client-thread-1",
                provider_thread_ref: None,
                external_address: "synthetic-client@example.com",
                external_name: None,
                subject: Some("Synthetic lease question"),
                body: "Did the landlord sign the lease?",
                raw_storage_key: None,
                source_page: None,
                source_channel: None,
                matter_consent: false,
                promotional_opt_in: false,
                email_conversation_id: None,
                attachments: Vec::new(),
                project_id: Some(project.id),
                occurred_at: "2026-12-01T10:00:00Z",
            },
        )
        .await
        .unwrap()
        .conversation_id;
        sqlx::query("UPDATE inbox_conversation SET person_id = $2, project_id = $3 WHERE id = $1")
            .bind(conversation)
            .bind(client)
            .bind(project.id)
            .execute(pg.pool())
            .await
            .unwrap();
        // A client sees only the matters that wear the serving host's Brand.
        sqlx::query("UPDATE project SET brand = 'neon' WHERE id = $1")
            .bind(project.id)
            .execute(pg.pool())
            .await
            .unwrap();
        let own = session(client, Role::Client);
        let path = format!("/portal/client/inbox/{conversation}");
        let page = send(&router, &sessions, &own, &path, None).await;
        assert_eq!(page.status(), StatusCode::OK);
        let page = html(page).await;
        assert!(page.contains("Synthetic lease question"));
        assert!(page.contains("Did the landlord sign the lease?"));
        let other = session(stranger, Role::Client);
        let unknown = format!("/portal/client/inbox/{}", Uuid::now_v7());
        for (viewer, path) in [
            (&other, path.as_str()),
            (&own, unknown.as_str()),
            (&own, "/portal/client/inbox/not-a-conversation"),
        ] {
            let refused = send(&router, &sessions, viewer, path, None).await;
            assert_eq!(refused.status(), StatusCode::NOT_FOUND, "{path}");
        }
    })
    .await;
}

struct DaybridgeSkill;

#[async_trait::async_trait]
impl AgentRouter for DaybridgeSkill {
    async fn next_step(&self, _: &[Turn], _: &[Value]) -> Result<Step, RouterError> {
        panic!("the narrowed chat omitted its system context")
    }

    async fn measured_chat_step(
        &self,
        _: &[Turn],
        _: &[Value],
        system: &str,
    ) -> Result<(Step, TokenUsage), RouterError> {
        assert!(system.contains("divorce-client-questions"));
        Ok((
            Step::Done("Applied the Daybridge skill.".into()),
            TokenUsage {
                input: Some(23),
                output: Some(7),
                ..TokenUsage::default()
            },
        ))
    }
}

#[tokio::test]
async fn an_empty_personal_balance_keeps_the_prompt_without_invoking_the_router() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let owner = session(person(&pg, Role::Client).await, Role::Client);
        let (router, sessions) = router(Arc::new(NoCompletion)).await;
        let href = new_chat(&router, &sessions, &owner).await;
        let response = send(
            &router,
            &sessions,
            &owner,
            &format!("{href}/turns"),
            Some(prompt_form(&owner, "Synthetic+question")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let entries = store::assistant_chat::turns(&pg, owner.person_id.unwrap(), chat_id(&href))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].content, "Synthetic question");
        assert!(entries[1].content.contains("Workspace Credit"));
        let page = html(send(&router, &sessions, &owner, &href, None).await).await;
        assert!(page.contains("/portal/profile#workspace-credit"));
    })
    .await;
}

#[tokio::test]
async fn workspace_credit_stays_on_the_portal_before_and_during_checkout() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let client_id = person(&pg, Role::Client).await;
        let client = session(client_id, Role::Client);
        let (router, sessions) = router(Arc::new(NoCompletion)).await;
        let profile = "/portal/profile#workspace-credit";
        let top_up_path = "/portal/profile/workspace-credit/top-up";
        let return_path = "/portal/profile/workspace-credit/return";

        let response = send(&router, &sessions, &client, return_path, None).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), profile);
        for dollars in [9, i64::MAX] {
            let form = format!("_csrf={}&dollars={dollars}", client.csrf_token);
            let response = send(&router, &sessions, &client, top_up_path, Some(form)).await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(
                location(&response),
                "/portal/profile?top_up=minimum#workspace-credit"
            );
        }

        fund_client(&pg, client_id).await;
        let db = ApplicationStore::uninitialized();
        let firm = store::firms::firm_id_for_brand_key(&db, "neon")
            .await
            .unwrap()
            .unwrap();
        let project_id = store::personal_projects::credit_project(&pg, client_id, firm)
            .await
            .unwrap()
            .unwrap();
        let project = store::projects::find_by_id(&db, project_id)
            .await
            .unwrap()
            .unwrap();
        assert!(store::firm_secrets::stripe_trust_route(&db, &project)
            .await
            .unwrap()
            .is_none());

        let empty = send(&router, &sessions, &client, return_path, None).await;
        assert_eq!(empty.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&empty), profile);

        let now = chrono::Utc::now();
        let top_up = store::credit_top_ups::open(
            &pg,
            &store::credit_top_ups::NewTopUp {
                person_id: client_id,
                email: client.email.as_deref().unwrap(),
                project_id,
                firm_id: firm,
                account_id: "acct_synthetic",
                top_up_cents: 1_000,
            },
            now,
        )
        .await
        .unwrap();
        store::purchases::record_stripe_checkout(
            &pg,
            top_up.id,
            "cs_synthetic",
            "https://checkout.example.test/synthetic",
            now,
        )
        .await
        .unwrap();
        let pending = send(&router, &sessions, &client, return_path, None).await;
        assert_eq!(pending.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            location(&pending),
            "/portal/profile?top_up=pending#workspace-credit"
        );
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn the_inbox_drafts_a_reply_only_for_a_lawyer_who_may_send_it_and_meters_the_allowance() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let owner_id = person(&pg, Role::Owner).await;
        let owner = session(owner_id, Role::Owner);
        let (router, sessions) = router(Arc::new(ReplyDraft)).await;
        let db = ApplicationStore::uninitialized();
        let firm = store::firms::firm_id_for_brand_key(&db, "neon")
            .await
            .unwrap()
            .unwrap();
        let text = store::inbox::ingest_inbound(
            &db,
            &store::inbox::IngestInbound {
                firm_id: firm,
                brand_key: None,
                interaction_type: None,
                provider_post_id: None,
                parent_provider_message_id: None,
                visibility: None,
                channel: store::inbox::channel::SMS,
                provider_account: "synthetic-number",
                provider_message_id: "synthetic-draft-1",
                provider_thread_ref: None,
                external_address: "sms:synthetic-sender",
                external_name: None,
                subject: None,
                body: "Is Friday's hearing still on?",
                raw_storage_key: None,
                source_page: None,
                source_channel: None,
                matter_consent: false,
                promotional_opt_in: false,
                email_conversation_id: None,
                attachments: Vec::new(),
                project_id: None,
                occurred_at: "2026-12-01T10:00:00Z",
            },
        )
        .await
        .unwrap()
        .conversation_id;
        let path = format!("/app/inbox/{text}/assistant-reply");
        let ask = json!({ "instructions": "Say it moved to Monday." });

        let no_token = post_json(&router, &sessions, &owner, &path, &ask, false).await;
        assert_eq!(no_token.status(), StatusCode::FORBIDDEN);
        // The policy keeps a client out of the Firm Inbox; the handler keeps a Clerk from drafting.
        for (role, status) in [
            (Role::Clerk, StatusCode::NOT_FOUND),
            (Role::Client, StatusCode::FORBIDDEN),
        ] {
            let viewer = session(person(&pg, role).await, role);
            let refused = post_json(&router, &sessions, &viewer, &path, &ask, true).await;
            assert_eq!(refused.status(), status, "{role:?}");
        }
        let stranger = format!("/app/inbox/{}/assistant-reply", Uuid::now_v7());
        let missing = post_json(&router, &sessions, &owner, &stranger, &ask, true).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        let malformed = "/app/inbox/not-a-conversation/assistant-reply";
        let unread = post_json(&router, &sessions, &owner, malformed, &ask, true).await;
        assert_eq!(unread.status(), StatusCode::NOT_FOUND);
        let rambling = json!({ "instructions": "word ".repeat(2_000) });
        let too_long = post_json(&router, &sessions, &owner, &path, &rambling, true).await;
        assert_eq!(too_long.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(html(too_long).await.contains("Shorten the instructions"));

        let before = store::daily_chat_allowance::remaining(&pg, owner_id, chrono::Utc::now())
            .await
            .unwrap();
        let drafted = post_json(&router, &sessions, &owner, &path, &ask, true).await;
        assert_eq!(drafted.status(), StatusCode::OK);
        let body: Value = serde_json::from_str(&html(drafted).await).unwrap();
        assert_eq!(body["body"], "Friday's hearing moved to Monday.");
        assert!(
            store::daily_chat_allowance::remaining(&pg, owner_id, chrono::Utc::now())
                .await
                .unwrap()
                < before
        );
        // A draft is only proposed text: the conversation holds the client's message alone.
        let thread = store::inbox::intake_detail(&db, owner_id, text)
            .await
            .unwrap();
        assert_eq!(thread.messages.len(), 1);
        let spent = before - 10_000;
        let hold =
            store::daily_chat_allowance::reserve(&pg, owner_id, firm, spent, chrono::Utc::now())
                .await
                .unwrap()
                .unwrap();
        store::daily_chat_allowance::settle(&pg, &hold, spent)
            .await
            .unwrap();
        let broke = post_json(&router, &sessions, &owner, &path, &ask, true).await;
        assert_eq!(broke.status(), StatusCode::PAYMENT_REQUIRED);
        assert!(html(broke)
            .await
            .contains("It resets at midnight Pacific time."));

        let other = session(person(&pg, Role::Owner).await, Role::Owner);
        let lost = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
            Box::pin(async {
                let answer = post_json(&router, &sessions, &other, &path, &ask, true).await;
                answer.status() == StatusCode::INTERNAL_SERVER_ERROR
            })
        })
        .await;
        assert!(lost.contains(&true));

        // Another lawyer's untouched allowance meets no model, then a failed one.
        let peer = session(person(&pg, Role::Owner).await, Role::Owner);
        for (model, status) in [
            (
                Arc::new(NullRouter) as Arc<dyn AgentRouter>,
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (Arc::new(Outage), StatusCode::BAD_GATEWAY),
        ] {
            let (router, sessions) = self::router(model).await;
            let refused = post_json(&router, &sessions, &peer, &path, &ask, true).await;
            assert_eq!(refused.status(), status);
        }
    })
    .await;
}

/// Finishes without a word, or deletes the chat it was asked to answer.
struct Silent {
    deletes: Option<PostgresDb>,
}

#[async_trait::async_trait]
impl AgentRouter for Silent {
    async fn next_step(&self, _: &[Turn], _: &[Value]) -> Result<Step, RouterError> {
        if let Some(pg) = &self.deletes {
            sqlx::query("DELETE FROM assistant_chat")
                .execute(pg.pool())
                .await
                .unwrap();
            return Ok(Step::Done("Too late.".into()));
        }
        Ok(Step::Done("  ".into()))
    }
}

/// An empty completion is answered in plain words, and an answer to a chat
/// deleted while it was written has nowhere to go.
#[tokio::test]
async fn an_empty_completion_is_explained_and_a_deleted_chat_takes_no_answer() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let owner = session(person(&pg, Role::Client).await, Role::Client);
        store::test_support::seed_compiled_brands_postgres(&ApplicationStore::uninitialized())
            .await;
        fund_client(&pg, owner.person_id.unwrap()).await;
        for deletes in [None, Some(pg.clone())] {
            let deleted = deletes.is_some();
            let (router, sessions) = router(Arc::new(Silent { deletes })).await;
            let href = new_chat(&router, &sessions, &owner).await;
            let action = format!("{href}/turns");
            let prompt = Some(prompt_form(&owner, "Synthetic"));
            let response = send(&router, &sessions, &owner, &action, prompt).await;
            if deleted {
                assert_eq!(response.status(), StatusCode::NOT_FOUND);
                continue;
            }
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let turns = store::assistant_chat::turns(&pg, owner.person_id.unwrap(), chat_id(&href))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(turns.len(), 2);
            assert!(!turns[1].content.trim().is_empty());
        }
    })
    .await;
}

/// Fails to write any reply.
struct Outage;

#[async_trait::async_trait]
impl AgentRouter for Outage {
    async fn next_step(&self, _: &[Turn], _: &[Value]) -> Result<Step, RouterError> {
        Err(RouterError::Transport("synthetic outage".into()))
    }
}

struct ReplyDraft;

#[async_trait::async_trait]
impl AgentRouter for ReplyDraft {
    async fn next_step(&self, _: &[Turn], _: &[Value]) -> Result<Step, RouterError> {
        panic!("a reply draft runs one metered step")
    }

    async fn measured_chat_step(
        &self,
        history: &[Turn],
        tools: &[Value],
        system: &str,
    ) -> Result<(Step, TokenUsage), RouterError> {
        assert!(tools.is_empty());
        assert!(system.contains("You draft one reply a lawyer will review"));
        let [Turn::User(prompt)] = history else {
            panic!("one prompt")
        };
        assert!(prompt.contains("Channel: text message"));
        assert!(prompt.contains("Is Friday's hearing still on?"));
        assert!(prompt.contains("Say it moved to Monday."));
        Ok((
            Step::Done("Friday's hearing moved to Monday.".into()),
            TokenUsage::default(),
        ))
    }
}

struct NoCompletion;

#[async_trait::async_trait]
impl AgentRouter for NoCompletion {
    async fn next_step(&self, _: &[Turn], _: &[Value]) -> Result<Step, RouterError> {
        panic!("an unfunded chat invoked the router");
    }
}

#[tokio::test]
async fn client_chat_audits_the_owner_and_refuses_a_tool_outside_its_catalog() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let owner_id = person(&pg, Role::Client).await;
        let owner = session(owner_id, Role::Client);
        let (router, sessions) = router(Arc::new(RefusedTool)).await;
        fund_client(&pg, owner_id).await;
        let href = new_chat(&router, &sessions, &owner).await;
        let audit = Arc::new(std::sync::Mutex::new(Vec::new()));
        let events = Arc::clone(&audit);
        let capture_thread = std::thread::current().id();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
            .with_writer(move || -> Box<dyn std::io::Write> {
                if std::thread::current().id() == capture_thread {
                    Box::new(AuditWriter(Arc::clone(&events)))
                } else {
                    Box::new(std::io::sink())
                }
            })
            .try_init()
            .unwrap();
        let response = send(
            &router,
            &sessions,
            &owner,
            &format!("{href}/turns"),
            Some(prompt_form(&owner, "Private+synthetic+question")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let audit = String::from_utf8(audit.lock().unwrap().clone()).unwrap();
        let events: Vec<_> = audit
            .lines()
            .filter(|line| line.contains("mcp.tool.authorization"))
            .collect();
        assert_eq!(events.len(), 2, "{audit}");
        for event in &events {
            assert!(event.contains(&format!("person_id={owner_id}")), "{event}");
            assert!(event.contains(r#"role="client""#), "{event}");
        }
        assert!(events[0].contains(r#"outcome="forbidden""#));
        assert!(events[1].contains(r#"outcome="ok""#));
        let turn = audit
            .lines()
            .find(|line| line.contains("Assistant Chat turn finished"))
            .unwrap_or_else(|| panic!("Missing turn summary in captured log: {audit}"));
        for field in [
            "input_tokens=",
            "output_tokens=",
            "cost_micros=",
            "latency_ms=",
        ] {
            assert!(turn.contains(field), "{turn}");
        }
        assert!(!audit.contains("Private synthetic question"));
        assert!(!audit.contains("I looked up the definition."));
    })
    .await;
}

#[tokio::test]
async fn chat_project_list_stays_at_the_serving_firm_and_respects_participation() {
    use store::participation::DriRequest;
    use store::projects::DriSide;
    use store::test_support::seed_project_on_firm;

    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let client = session(person(&pg, Role::Client).await, Role::Client);
        let lawyer = person(&pg, Role::Lawyer).await;
        let (router, sessions) = router(Arc::new(ProjectList)).await;
        fund_client(&pg, client.person_id.unwrap()).await;
        let db = ApplicationStore::uninitialized();
        let firm = store::firms::firm_id_for_brand_key(&db, "neon")
            .await
            .unwrap()
            .unwrap();
        let (foreign, _) = store::test_support::seed_firm_with_new_brand(&db, "foreign-chat").await;
        let local = seed_project_on_firm(&db, Some(firm), "Synthetic Local")
            .await
            .id;
        let second = seed_project_on_firm(&db, Some(firm), "Synthetic Second")
            .await
            .id;
        let unrelated = seed_project_on_firm(&db, Some(firm), "Synthetic Unrelated")
            .await
            .id;
        let foreign = seed_project_on_firm(&db, Some(foreign), "Synthetic Foreign")
            .await
            .id;
        for (person_id, project_id, dri) in [
            (client.person_id.unwrap(), local, DriRequest::Unchanged),
            (client.person_id.unwrap(), second, DriRequest::Unchanged),
            (client.person_id.unwrap(), foreign, DriRequest::Unchanged),
            (lawyer, local, DriRequest::Designate(DriSide::Lawyer)),
        ] {
            store::participation::add_participant(
                &db,
                &store::participation::AddParticipantCommand {
                    project_id,
                    person_id,
                    dri,
                    actor: store::participation::DriActor::System,
                },
            )
            .await
            .unwrap();
        }
        for (owner, scope, question) in [
            (&client, None, "List+both"),
            (&client, Some(local), "List+one"),
        ] {
            let mut body = format!("_csrf={}", owner.csrf_token);
            if let Some(project) = scope {
                write!(body, "&project_id={project}").unwrap();
            }
            let created = send(&router, &sessions, owner, "/portal/chat", Some(body)).await;
            assert_eq!(created.status(), StatusCode::SEE_OTHER);
            let response = send(
                &router,
                &sessions,
                owner,
                &format!("{}/turns", location(&created)),
                Some(prompt_form(owner, question)),
            )
            .await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
        }
        for project in [unrelated, foreign] {
            let forbidden = send(
                &router,
                &sessions,
                &client,
                "/portal/chat",
                Some(format!("_csrf={}&project_id={project}", client.csrf_token)),
            )
            .await;
            assert_eq!(forbidden.status(), StatusCode::NOT_FOUND);
        }
    })
    .await;
}

struct ProjectList;

#[async_trait::async_trait]
impl AgentRouter for ProjectList {
    async fn next_step(&self, history: &[Turn], tools: &[Value]) -> Result<Step, RouterError> {
        assert!(tools.iter().any(|tool| tool["name"] == "list_projects"));
        if let Some(Turn::Result { content, .. }) = history.last() {
            let projects = content["structuredContent"]["projects"].as_array().unwrap();
            let names = projects
                .iter()
                .map(|project| project["name"].as_str().unwrap())
                .collect::<Vec<_>>();
            let expected: &[&str] = match &history[0] {
                Turn::User(prompt) if prompt == "List both" => {
                    &["Signals", "Synthetic Local", "Synthetic Second"]
                }
                _ => &["Synthetic Local"],
            };
            assert_eq!(names, expected);
            return Ok(Step::Done("I found your Project.".into()));
        }
        Ok(Step::Call(RoutedCall::named("list_projects", json!({}))))
    }
}

struct AuditWriter(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for AuditWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct RefusedTool;

#[async_trait::async_trait]
impl AgentRouter for RefusedTool {
    async fn next_step(&self, history: &[Turn], tools: &[Value]) -> Result<Step, RouterError> {
        assert!(!tools.iter().any(|tool| tool["name"] == "create_person"));
        match history.last() {
            Some(Turn::Result {
                tool_name, content, ..
            }) if tool_name == "create_person" => {
                assert_eq!(content["isError"], true);
                assert!(content["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("forbidden:"));
                Ok(Step::Call(RoutedCall::named(
                    "glossary_show",
                    json!({"term": "Matter"}),
                )))
            }
            Some(Turn::Result { content, .. }) => {
                assert_eq!(content["structuredContent"]["title"], "Matter");
                Ok(Step::Done("I looked up the definition.".into()))
            }
            _ => Ok(Step::Call(RoutedCall::named("create_person", json!({})))),
        }
    }
}

#[tokio::test]
async fn assistant_chat_routes_require_an_interactive_client_session() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let (router, sessions) = router(Arc::new(NullRouter)).await;
        let anonymous = router
            .clone()
            .oneshot(Request::get("/portal/chat").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);
        assert!(location(&anonymous).starts_with("/auth/login"));

        let mut client = session(person(&pg, Role::Client).await, Role::Client);
        let response = send(&router, &sessions, &client, "/portal/chat", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(html(response)
            .await
            .contains("Chats expire 30 days after they start. Restricted disaster recovery backups may retain copies temporarily."));
        client.source = SessionSource::Ci;
        client.scope = Some(portal::session::SessionScope::Document(
            portal::session::DocumentScope {
                project_id: Uuid::now_v7(),
                project_code: "synthetic-project".into(),
            },
        ));
        let response = send(&router, &sessions, &client, "/portal/chat", None).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let unknown = router
            .oneshot(Request::get("/portal/chat/x/y").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
        assert!(!unknown.headers().contains_key(header::LOCATION));
    })
    .await;
}

#[tokio::test]
async fn post_redirect_get_keeps_prompt_tool_result_reply_and_usage_private() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let owner = session(person(&pg, Role::Client).await, Role::Client);
        let other_client = session(person(&pg, Role::Client).await, Role::Client);
        let firm_owner = session(person(&pg, Role::Owner).await, Role::Owner);
        let (router, sessions) = router(Arc::new(Scripted)).await;
        fund_client(&pg, owner.person_id.unwrap()).await;
        let href = new_chat(&router, &sessions, &owner).await;
        let action = format!("{href}/turns");
        let submitted = send(
            &router,
            &sessions,
            &owner,
            &action,
            Some(prompt_form(&owner, "What+is+a+Matter%3F")),
        )
        .await;
        assert_eq!(submitted.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&submitted), href);

        assert_transcript(&pg, &owner, &href).await;
        let page = send(&router, &sessions, &owner, &href, None).await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers()[header::CACHE_CONTROL], "private, no-store");
        let html = html(page).await;
        assert!(html.contains("What is a Matter?"));
        assert!(html.contains("A Matter is a legal engagement."));
        assert!(html.contains("Your Assistant Chats"));
        // The client's own sidebar stays on screen beside the chat list.
        assert!(html.contains(r#"aria-label="Client view""#), "{html}");
        assert_retention(&pg, &owner, &href, &html).await;

        for (viewer, refusal) in [
            (&other_client, StatusCode::NOT_FOUND),
            (&firm_owner, StatusCode::FORBIDDEN),
        ] {
            let response = send(&router, &sessions, viewer, &href, None).await;
            assert_eq!(response.status(), refusal);
            let foreign = send(
                &router,
                &sessions,
                viewer,
                &action,
                Some(prompt_form(viewer, "Writer")),
            )
            .await;
            assert_eq!(foreign.status(), refusal);
        }
        assert_transcript(&pg, &owner, &href).await;

        // The next prompt answers in the same chat, after the first exchange.
        let again = prompt_form(&owner, "What+is+a+Matter%3F");
        let answered = send(&router, &sessions, &owner, &action, Some(again)).await;
        assert_eq!(location(&answered), href);
        let page = send(&router, &sessions, &owner, &href, None).await;
        let html = self::html(page).await;
        assert_eq!(html.matches("A Matter is a legal engagement.").count(), 2);
    })
    .await;
}

#[tokio::test]
async fn invalid_forms_store_nothing_and_unconfigured_chat_answers_explicitly() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let owner = session(person(&pg, Role::Client).await, Role::Client);
        let (router, sessions) = router(Arc::new(NullRouter)).await;
        fund_client(&pg, owner.person_id.unwrap()).await;
        let href = new_chat(&router, &sessions, &owner).await;
        let action = format!("{href}/turns");
        let no_csrf = send(
            &router,
            &sessions,
            &owner,
            &action,
            Some("prompt=No+token".into()),
        )
        .await;
        assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
        for invalid in ["+".into(), "a".repeat(8001)] {
            let response = send(
                &router,
                &sessions,
                &owner,
                &action,
                Some(prompt_form(&owner, &invalid)),
            )
            .await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let flashed = location(&response).to_owned();
            assert_eq!(flashed, format!("{href}?invalid=1"));
            let page = send(&router, &sessions, &owner, &flashed, None).await;
            assert_eq!(page.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(html(page)
                .await
                .contains("Enter a message of 1–8,000 characters."));
        }
        let id = chat_id(&href);
        let owner_id = owner.person_id.unwrap();
        assert!(store::assistant_chat::turns(&pg, owner_id, id)
            .await
            .unwrap()
            .unwrap()
            .is_empty());
        let response = send(
            &router,
            &sessions,
            &owner,
            &action,
            Some(prompt_form(&owner, "Synthetic")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let page = send(&router, &sessions, &owner, &href, None).await;
        assert!(html(page)
            .await
            .contains("Assistant is not configured in this environment"));
    })
    .await;
}

async fn assert_transcript(pg: &PostgresDb, owner: &SessionData, href: &str) {
    let entries = store::assistant_chat::turns(pg, owner.person_id.unwrap(), chat_id(href))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        entries.iter().map(|turn| turn.kind).collect::<Vec<_>>(),
        [
            TurnKind::Prompt,
            TurnKind::ToolCall,
            TurnKind::ToolResult,
            TurnKind::Reply
        ]
    );
    assert_eq!(entries[1].tool_name.as_deref(), Some("glossary_show"));
    assert_eq!(entries[1].input_tokens, Some(23));
    assert!(entries[2].content.contains("Matter"));
    assert_eq!(entries[3].output_tokens, Some(7));
}

struct Scripted;

#[async_trait::async_trait]
impl AgentRouter for Scripted {
    async fn next_step(&self, history: &[Turn], tools: &[Value]) -> Result<Step, RouterError> {
        assert!(tools.iter().any(|tool| tool["name"] == "glossary_show"));
        assert!(!tools.iter().any(|tool| tool["name"] == "create_person"));
        if let Some(Turn::Result { content, .. }) = history.last() {
            assert_eq!(content["structuredContent"]["title"], "Matter");
            return Ok(Step::Done("A Matter is a legal engagement.".into()));
        }
        Ok(Step::Call(RoutedCall::named(
            "glossary_show",
            json!({"term": "Matter"}),
        )))
    }

    async fn measured_step(
        &self,
        history: &[Turn],
        tools: &[Value],
    ) -> Result<(Step, TokenUsage), RouterError> {
        Ok((
            self.next_step(history, tools).await?,
            TokenUsage {
                input: Some(23),
                output: Some(7),
                ..TokenUsage::default()
            },
        ))
    }
}

struct Priced(Arc<dyn AgentRouter>);

#[async_trait::async_trait]
impl AgentRouter for Priced {
    fn chat_pricing(&self, _: &[Turn], _: &[Value], _: &str) -> Option<ChatPricing<'_>> {
        Some(ChatPricing {
            model: gateway::rates::SONNET_5_5,
            location: "global",
            input_bytes: 2_000,
            max_output_tokens: 4_096,
        })
    }

    async fn next_step(&self, history: &[Turn], tools: &[Value]) -> Result<Step, RouterError> {
        self.0.next_step(history, tools).await
    }

    async fn measured_chat_step(
        &self,
        history: &[Turn],
        tools: &[Value],
        system: &str,
    ) -> Result<(Step, TokenUsage), RouterError> {
        let (step, mut usage) = self.0.measured_chat_step(history, tools, system).await?;
        usage.input.get_or_insert(23);
        usage.output.get_or_insert(7);
        Ok((step, usage))
    }
}

async fn fund_client(pg: &PostgresDb, person: Uuid) {
    let db = ApplicationStore::uninitialized();
    store::entity_types::find_or_create(&db, "Human")
        .await
        .unwrap();
    for (name, code, kind) in [
        ("United States", "US", "country"),
        ("Nevada", "NV", "state"),
    ] {
        store::jurisdictions::create(
            &db,
            &store::jurisdictions::NewJurisdiction::new(name, code, kind),
        )
        .await
        .unwrap();
    }
    let firm = store::firms::firm_id_for_brand_key(&db, "neon")
        .await
        .unwrap()
        .unwrap();
    let project = store::personal_projects::ensure_credit_project(pg, person, firm, "neon")
        .await
        .unwrap();
    store::workspace_credit::top_up(&db, pg, firm, project, 10_000_000, "synthetic-top-up")
        .await
        .unwrap();
}

async fn router(provider: Arc<dyn AgentRouter>) -> (Router, SessionStore) {
    let db = ApplicationStore::uninitialized();
    store::test_support::seed_compiled_brands_postgres(&db).await;
    let state = AppState {
        policy: PolicyClient::embedded().unwrap(),
        assistant_chat_router: Some(Arc::new(Priced(provider))),
        ..portal::test_support::app_state(db).await
    };
    let sessions = state.sessions.clone();
    // The page renders on Dioxus's own task, which reaches the fixture pool through the request.
    let pg = PostgresDb::application().await.unwrap();
    (
        portal::test_support::on_neon_host(portal::router(state).layer(axum::Extension(pg))),
        sessions,
    )
}

async fn person(pg: &PostgresDb, role: Role) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO person (id, name, email, role) VALUES ($1, 'Synthetic Person', $2, $3)",
    )
    .bind(id)
    .bind(format!("{id}@example.com"))
    .bind(role.as_str())
    .execute(pg.pool())
    .await
    .unwrap();
    id
}

fn session(person_id: Uuid, role: Role) -> SessionData {
    SessionData {
        person_id: Some(person_id),
        email: Some(format!("{person_id}@example.com")),
        ..SessionData::fresh("synthetic-chat-viewer", role)
    }
}

async fn new_chat(router: &Router, sessions: &SessionStore, session: &SessionData) -> String {
    let response = send(
        router,
        sessions,
        session,
        "/portal/chat",
        Some(format!("_csrf={}", session.csrf_token)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    location(&response).to_owned()
}

fn chat_id(href: &str) -> Uuid {
    let encoded = href
        .strip_prefix("/portal/chat/")
        .expect("chat detail route");
    Uuid::parse_str(encoded).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn prompt_form(session: &SessionData, encoded: &str) -> String {
    format!("_csrf={}&prompt={encoded}", session.csrf_token)
}

async fn send(
    router: &Router,
    sessions: &SessionStore,
    session: &SessionData,
    path: &str,
    form: Option<String>,
) -> Response {
    send_on(router, sessions, session, None, path, form).await
}

/// Sends on a Brand's own host, which decides the matters a client may open.
async fn send_on(
    router: &Router,
    sessions: &SessionStore,
    session: &SessionData,
    host: Option<&str>,
    path: &str,
    form: Option<String>,
) -> Response {
    let mut request = Request::builder().uri(path).header(
        header::COOKIE,
        format!("navigator_session={}", sessions.encode(session)),
    );
    if let Some(host) = host {
        request = request.header(header::HOST, host);
    }
    let request = if let Some(form) = form {
        request
            .method("POST")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form))
    } else {
        request.body(Body::empty())
    };
    router.clone().oneshot(request.unwrap()).await.unwrap()
}

async fn post_json(
    router: &Router,
    sessions: &SessionStore,
    session: &SessionData,
    path: &str,
    body: &Value,
    with_token: bool,
) -> Response {
    let mut request = Request::post(path)
        .header(
            header::COOKIE,
            format!("navigator_session={}", sessions.encode(session)),
        )
        .header(header::CONTENT_TYPE, "application/json");
    if with_token {
        request = request.header("x-csrf-token", &session.csrf_token);
    }
    router
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn html(response: Response) -> String {
    String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

async fn assert_retention(pg: &PostgresDb, owner: &SessionData, href: &str, html: &str) {
    let chat = store::assistant_chat::get_for(pg, owner.person_id.unwrap(), chat_id(href))
        .await
        .unwrap()
        .unwrap();
    let label = format!("Expires on {}", chat.expires_at.format("%B %-d, %Y"));
    assert_eq!(
        html.matches(&label).count(),
        2,
        "list and header show the retained date"
    );
    assert_eq!(
        html.matches("Chats expire 30 days after they start. Restricted disaster recovery backups may retain copies temporarily.")
            .count(),
        1
    );
}
