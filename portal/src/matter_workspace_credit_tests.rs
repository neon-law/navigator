//! Every Matter Workspace completion reserves its worst case against
//! Workspace Credit first, so a client never spends past the balance.

use super::*;
use gateway::rates::{MicroRates, RateRow};
use gateway::stub::StubModelProvider;
use store::test_support::{
    seed_firm_with_new_brand, seed_project_notation, seed_project_on_firm,
    with_native_application_fixture,
};
use store::workspace_credit::{self, Balance};

/// One micro per output token times 2.4, nothing for input: a pass's worst
/// case is 9,831 micros (4,096 tokens) and the stub's 500-token answer costs
/// 1,200, so a one-cent balance covers exactly one pass.
fn priced() -> StubModelProvider {
    let mut stub = StubModelProvider::new();
    stub.set_rates(RateRow {
        model: "stub-model",
        location: "us",
        effective: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        rates: MicroRates {
            input: 0,
            output: 2_400_000,
            cache_write_5m: 0,
            cache_write_1h: 0,
            cache_read: 0,
        },
        long_context: None,
    });
    stub
}

struct Matter {
    state: WorkspaceState,
    admitted: Admitted,
    firm: Uuid,
    stub: Arc<StubModelProvider>,
}

async fn matter(
    db: ApplicationStore,
    pg: PostgresDb,
    stub: StubModelProvider,
    cents: i64,
) -> Matter {
    let tag = Uuid::new_v4().simple().to_string();
    let (firm, client) = seed_firm_with_new_brand(&db, &format!("synthetic{}", &tag[..10])).await;
    let project = seed_project_on_firm(&db, Some(firm), "Workspace credit matter").await;
    seed_project_notation(&db, project.id, client, Some("onboarding")).await;
    if cents > 0 {
        workspace_credit::top_up(&db, &pg, firm, project.id, cents * 10_000, "synthetic")
            .await
            .unwrap();
    }
    let app = crate::test_support::app_state(db.clone()).await;
    let stub = Arc::new(stub);
    Matter {
        state: WorkspaceState {
            application_store: db,
            storage: app.storage.clone(),
            kms: app.runtime_kms.clone(),
            pg: Some(pg),
            model: Some(stub.clone()),
        },
        admitted: Admitted {
            project: Project {
                brand: "daybridge".into(),
                ..project
            },
            person_id: client,
            viewer: MatterViewer::Client,
        },
        firm,
        stub,
    }
}

impl Matter {
    async fn balance(&self) -> Balance {
        workspace_credit::balance(
            self.state.pg.as_ref().unwrap(),
            self.firm,
            self.admitted.project.id,
        )
        .await
        .unwrap()
    }

    async fn turns(&self) -> Vec<ledger::WorkspaceTurn> {
        ledger::history(self.state.pg.as_ref().unwrap(), self.admitted.project.id)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn at_zero_balance_the_model_is_never_called_and_the_question_is_kept() {
    with_native_application_fixture(|db, pg| async move {
        let m = matter(db, pg, priced(), 0).await;
        let outcome = exchange(&m.state, &m.admitted, "When is my hearing?").await;
        assert!(
            matches!(outcome, Err(ExchangeError::OutOfCredit)),
            "{outcome:?}"
        );
        assert!(m.stub.calls().is_empty());
        let turns = m.turns().await;
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].content, "When is my hearing?");
    })
    .await;
}

#[tokio::test]
async fn credit_for_one_pass_stops_a_tool_loop_after_it_with_the_out_of_credit_reply() {
    with_native_application_fixture(|db, pg| async move {
        let stub = priced();
        stub.queue_tool_calls(vec![gateway::ToolCall {
            id: "call-1".into(),
            name: "list_matter_documents".into(),
            input: serde_json::json!({}),
        }]);
        let m = matter(db, pg, stub, 1).await;
        let outcome = exchange(&m.state, &m.admitted, "What did the court order?").await;
        assert!(
            matches!(outcome, Err(ExchangeError::OutOfCredit)),
            "{outcome:?}"
        );
        assert_eq!(m.stub.calls().len(), 1);
        let reply = m.turns().await.pop().unwrap();
        assert_eq!(reply.kind, TurnKind::Reply);
        assert_eq!(reply.content, OUT_OF_CREDIT_REPLY);
        let left = m.balance().await;
        assert_eq!((left.settled_micros, left.reserved_micros), (8_800, 0));
    })
    .await;
}

#[tokio::test]
async fn an_answer_below_its_reservation_leaves_exactly_the_difference_available() {
    with_native_application_fixture(|db, pg| async move {
        let m = matter(db, pg, priced(), 1).await;
        exchange(&m.state, &m.admitted, "When is my hearing?")
            .await
            .unwrap();
        let left = m.balance().await;
        assert_eq!(left.available_micros(), 10_000 - 1_200);
        assert_eq!(left.reserved_micros, 0);
        assert_eq!(left.display_cents(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_provider_error_releases_the_whole_reservation() {
    with_native_application_fixture(|db, pg| async move {
        let stub = priced();
        stub.set_failure(Some("outage".into()));
        let m = matter(db, pg, stub, 1).await;
        let outcome = exchange(&m.state, &m.admitted, "When is my hearing?").await;
        assert!(
            matches!(outcome, Err(ExchangeError::Provider(_))),
            "{outcome:?}"
        );
        assert_eq!(m.stub.calls().len(), 1);
        let left = m.balance().await;
        assert_eq!((left.available_micros(), left.reserved_micros), (10_000, 0));
    })
    .await;
}

#[tokio::test]
async fn a_daybridge_answer_carries_the_declared_skill_text() {
    with_native_application_fixture(|db, pg| async move {
        let m = matter(db, pg, priced(), 1).await;
        exchange(&m.state, &m.admitted, "What is a parenting plan?")
            .await
            .unwrap();
        let sent = &m.stub.calls()[0];
        assert_eq!(
            sent.active_skills,
            vec![gateway::SkillId::new("divorce-client-questions")]
        );
        let system = gateway::render_system_context(&sent.active_skills);
        assert!(system.contains("Answering a divorce client's questions"));
    })
    .await;
}

#[test]
fn an_unknown_declared_skill_fails_closed() {
    let table: [(&str, &[&str]); 1] =
        [("daybridge", &["divorce-client-questions", "no-such-skill"])];
    assert!(matches!(
        declared_skills(&table, "daybridge"),
        Err(ExchangeError::UnknownSkill(id)) if id.as_str() == "no-such-skill"
    ));
    assert!(declared_skills(&table, "neon").unwrap().is_empty());
}
