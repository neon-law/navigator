//! Legal Plan payments matched to their claims through the Firm route
//! (LAW-756).
use super::*;

/// A Firm with one ARAG plan, a lawyer, and two plan Projects.
struct Fixture {
    app: Router,
    pool: sqlx::PgPool,
    firm: Uuid,
    lawyer: Uuid,
    projects: [Uuid; 2],
}

async fn fixture(tag: &str) -> Fixture {
    let db = ApplicationStore::uninitialized();
    let pg = PostgresDb::application().await.unwrap();
    let pool = pg.pool().clone();
    sqlx::query("INSERT INTO brand(name,brand_key) VALUES ('Synthetic Payment Brand','neon') ON CONFLICT DO NOTHING")
        .execute(&pool).await.unwrap();
    let entity: Uuid = sqlx::query_scalar(
        "WITH kind AS (INSERT INTO entity_type(name) VALUES ($1) RETURNING id),
          place AS (INSERT INTO jurisdiction(name) VALUES ($1) RETURNING id)
          INSERT INTO entity(name,entity_type_id,jurisdiction_id)
          SELECT $1,kind.id,place.id FROM kind, place RETURNING id",
    )
    .bind(format!("Synthetic Payment {tag}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let admin = person(&db, &format!("{tag}-admin@example.com"), Role::Admin).await;
    let lawyer = person(&db, &format!("{tag}-lawyer@example.com"), Role::Lawyer).await;
    let firm = create_firm(&db, entity, admin).await;
    firms::ensure_membership(
        &db,
        &NewPersonFirmRole {
            person_id: lawyer,
            firm_id: firm,
            membership: FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .unwrap();
    let plan = legal_plans::create(
        &pg,
        firm,
        &NewLegalPlan {
            name: "ARAG".into(),
            contact: None,
            portal: None,
            acceptance_sla_hours: Some(24),
            turnaround_sla_days: Some(30),
            reporting_requirements: None,
        },
    )
    .await
    .unwrap();
    let mut projects = [Uuid::nil(); 2];
    for (index, slot) in projects.iter_mut().enumerate() {
        let project = projects::create(
            &db,
            &NewProject {
                code: format!("synthetic-{tag}-{index}"),
                name: format!("Synthetic {tag} {index}"),
                status: "open".into(),
                brand: store::test_support::project_brand_for_firm(&db, firm).await,
                firm_id: Some(firm),
                entity_id: entity,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        participation::add_participant(
            &db,
            &AddParticipantCommand {
                project_id: project.id,
                person_id: lawyer,
                dri: DriRequest::Unchanged,
                actor: DriActor::System,
            },
        )
        .await
        .unwrap();
        projects::set_plan_columns(
            &db,
            &pg,
            project.id,
            &PlanColumns {
                legal_plan_id: Some(plan.id),
                plan_case_number: Some(format!("sample-{tag}-case-{index}")),
                plan_member_id: Some("synthetic-member".into()),
                ..PlanColumns::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        *slot = project.id;
    }
    Fixture {
        app: crate::router(app_state(db).await),
        pool,
        firm,
        lawyer,
        projects,
    }
}

impl Fixture {
    async fn post(&self, uri: &str, body: &Value) -> (StatusCode, Value) {
        request(
            &self.app,
            "POST",
            uri,
            self.lawyer,
            Role::Lawyer,
            Some(body),
        )
        .await
    }

    /// A submitted fixed-fee claim on `project` with `reference` and `cents`.
    async fn submitted(&self, project: Uuid, reference: &str, cents: i32) -> Uuid {
        let route = format!("/app/api/projects/{project}/legal-plan-claims");
        let claim = Uuid::new_v4();
        for event in [
            json!({"type":"work_recorded","work":{
                "service":"arag_advice_only","benefit":"SAMPLE","performed_on":"2026-11-01",
                "attorney_minutes":30,
                "authorization":{"type":"fixed_fee","reference":"sample-benefit","cents":cents}
            }}),
            json!({"type":"prepared"}),
            json!({"type":"submission","provider_reference":reference,"claimed_cents":cents}),
        ] {
            let (status, body) = self.post(&route, &json!({
                "claim_id": claim, "event_id": Uuid::new_v4(), "occurred_on": "2026-11-02", "event": event,
            })).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        claim
    }

    async fn payments(&self, write: bool, payments: &[Value]) -> (StatusCode, Value) {
        self.post(
            &format!("/app/api/firms/{}/legal-plan-payments", self.firm),
            &json!({"write": write, "payments": payments}),
        )
        .await
    }

    async fn net_cents(&self, claim: Uuid) -> i64 {
        sqlx::query_scalar("SELECT (state->>'net_cents')::bigint FROM legal_plan_claim WHERE id=$1")
            .bind(claim)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn payment_events(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM legal_plan_claim_event e JOIN legal_plan_claim c ON c.id=e.claim_id
             WHERE c.project_id = ANY($1) AND e.event->>'type'='payment'",
        ).bind(&self.projects[..]).fetch_one(&self.pool).await.unwrap()
    }

    async fn explanations(&self, project: Uuid) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM asset WHERE project_id=$1 AND kind='invoice' AND deleted_at IS NULL",
        ).bind(project).fetch_one(&self.pool).await.unwrap()
    }
}

fn notice(number: &str, lines: &[(&str, i32)], deposit: i64) -> Value {
    use base64::Engine as _;
    let total: i64 = lines.iter().map(|(_, cents)| i64::from(*cents)).sum();
    json!({
        "notice": {
            "payment_number": number, "paid_on": "2026-12-01", "total_cents": total,
            "notice_message_id": format!("synthetic-notice-{number}"),
            "lines": lines.iter().map(|(claim, cents)| json!({"claim_reference": claim, "cents": cents})).collect::<Vec<_>>(),
            "deposit": {"cents": deposit, "deposited_on": "2026-12-03"},
        },
        "explanation": {
            "filename": format!("2026.12.01_eop-{number}.pdf"), "content_type": "application/pdf",
            "content_base64": base64::engine::general_purpose::STANDARD
                .encode(format!("%PDF-1.4 synthetic explanation {number}")),
        },
    })
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One payment run from dry run through rerun.
async fn payments_match_their_claims_by_claim_number_once() {
    with_postgres(Box::pin(async {
        let firm = fixture("payments").await;
        let [first, second] = firm.projects;
        let one = firm.submitted(first, "SYN-CLAIM-1", 8_000).await;
        let short = firm.submitted(first, "SYN-CLAIM-2", 6_000).await;
        let other = firm.submitted(second, "SYN-CLAIM-3", 5_000).await;

        // A payment for one claim: the dry run proposes, records nothing.
        let single = notice("SYN-PAY-1", &[("syn-claim-1", 8_000)], 8_000);
        let (status, dry) = firm.payments(false, std::slice::from_ref(&single)).await;
        assert_eq!(status, StatusCode::OK, "{dry}");
        let line = &dry["payments"][0]["lines"][0];
        assert_eq!(line["action"], "record_payment");
        assert_eq!(line["claim_id"], json!(one));
        assert_eq!(line["written"], false);
        assert_eq!(firm.payment_events().await, 0);
        let (status, wrote) = firm.payments(true, &[single]).await;
        assert_eq!(status, StatusCode::OK, "{wrote}");
        assert_eq!(wrote["payments"][0]["lines"][0]["written"], true);
        assert_eq!(firm.net_cents(one).await, 8_000);
        let (_, listed) = request(&firm.app, "GET", &format!("/app/api/projects/{first}/legal-plan-claims"),
            firm.lawyer, Role::Lawyer, None).await;
        let paid = listed.as_array().unwrap().iter().find(|row| row["id"] == json!(one)).unwrap();
        let event = &paid["evidence"].as_array().unwrap().last().unwrap()["event"];
        assert_eq!(event["reference"], "SYN-PAY-1");
        assert_eq!(event["remittance"]["claim_reference"], "syn-claim-1");
        assert_eq!(event["remittance"]["notice_message_id"], "synthetic-notice-SYN-PAY-1");

        // A deposit that does not match the payment writes nothing.
        let mismatch = notice("SYN-PAY-2", &[("syn-claim-3", 5_000)], 4_900);
        let (status, refused) = firm.payments(true, &[mismatch]).await;
        assert_eq!(status, StatusCode::OK, "{refused}");
        assert_eq!(
            refused["payments"][0]["deposit_problems"],
            json!(["the deposit amount does not match the payment total"])
        );
        assert_eq!(refused["payments"][0]["lines"][0]["written"], false);
        assert_eq!(firm.net_cents(other).await, 0);

        // One payment for several claims in two Projects, one short and one
        // unmatched. A partial write recorded the first Project only.
        let several = notice(
            "SYN-PAY-3",
            &[("SYN-CLAIM-2", 4_000), ("SYN-CLAIM-3", 5_000), ("SYN-CLAIM-404", 1_000)],
            10_000,
        );
        let (status, missing) = firm.payments(true, &[json!({"notice": several["notice"]})]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{missing}");
        let pg = PostgresDb::application().await.unwrap();
        let remittance: store::plan_claims::remittance::Remittance =
            serde_json::from_value(several["notice"].clone()).unwrap();
        let mut partial =
            store::plan_claims::remittance::plan(&pg, firm.firm, &firm.projects, &remittance).await.unwrap();
        store::plan_claims::remittance::write(
            &pg, firm.firm, firm.lawyer, chrono_tz::UTC, first, Uuid::new_v4(), &mut partial,
        ).await.unwrap();
        assert_eq!(firm.net_cents(short).await, 4_000);
        assert_eq!(firm.net_cents(other).await, 0);

        // The original names both matters, so each Project takes its own extract.
        let (status, whole) = firm.payments(true, std::slice::from_ref(&several)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{whole}");
        assert!(whole["error"].as_str().unwrap().contains("each Project's own"));
        assert_eq!(firm.net_cents(other).await, 0);
        let mut several = several;
        several["project_explanations"] = json!({
            "synthetic-payments-1": several["explanation"].clone(),
        });
        let (status, resumed) = firm.payments(true, std::slice::from_ref(&several)).await;
        assert_eq!(status, StatusCode::OK, "{resumed}");
        let lines = resumed["payments"][0]["lines"].as_array().unwrap();
        assert_eq!(lines[0]["action"], "already_recorded");
        assert_eq!(lines[1]["action"], "record_payment");
        assert_eq!(lines[1]["written"], true);
        assert_eq!(lines[1]["project_id"], json!(second));
        assert_eq!(lines[2]["action"], "review");
        assert_eq!(lines[2]["reason"], "no claim carries this claim number");
        assert_eq!(firm.net_cents(short).await, 4_000);
        assert_eq!(firm.net_cents(other).await, 5_000);
        assert_eq!(firm.explanations(second).await, 1);

        // The short line was flagged when it was matched.
        assert_eq!(partial.lines[0].short_by_cents, Some(2_000));

        // A rerun records nothing new.
        let events = firm.payment_events().await;
        let (status, again) = firm.payments(true, &[several]).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert!(again["payments"][0]["lines"].as_array().unwrap()[..2]
            .iter()
            .all(|line| line["action"] == "already_recorded" && line["written"] == false));
        assert_eq!(firm.payment_events().await, events);
        assert_eq!(firm.explanations(first).await, 1);
        assert_eq!(firm.explanations(second).await, 1);

        // Matched payment evidence is written only by matching.
        let forged = json!({
            "claim_id": other, "event_id": Uuid::new_v4(), "occurred_on": "2026-12-01",
            "event": {"type":"payment","reference":"SYN-PAY-9","cents":100,
                      "remittance":{"claim_reference":"SYN-CLAIM-3","explanation_asset_id":Uuid::new_v4()}},
        });
        let (status, _) = firm.post(&format!("/app/api/projects/{second}/legal-plan-claims"), &forged).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }))
    .await;
}

#[tokio::test]
async fn a_backfill_records_one_payment_adds_one_reference_and_leaves_the_orphan() {
    with_postgres(Box::pin(async {
        let firm = fixture("backfill").await;
        let [first, second] = firm.projects;
        let unpaid = firm.submitted(first, "SYN-BACKFILL-1", 7_000).await;
        let by_hand = firm.submitted(second, "SYN-BACKFILL-2", 5_000).await;
        let (status, paid) = firm.post(
            &format!("/app/api/projects/{second}/legal-plan-claims"),
            &json!({
                "claim_id": by_hand, "event_id": Uuid::new_v4(), "occurred_on": "2026-12-04",
                "event": {"type": "payment", "reference": "entered by hand", "cents": 5_000},
            }),
        ).await;
        assert_eq!(status, StatusCode::OK, "{paid}");
        let notices = [
            notice("SYN-BACKFILL-PAY-1", &[("SYN-BACKFILL-1", 7_000)], 7_000),
            notice("SYN-BACKFILL-PAY-2", &[("SYN-BACKFILL-2", 5_000)], 5_000),
            notice("SYN-BACKFILL-PAY-3", &[("SYN-BACKFILL-404", 1_000)], 1_000),
        ];

        let (status, dry) = firm.payments(false, &notices).await;
        assert_eq!(status, StatusCode::OK, "{dry}");
        let action = |report: &Value, payment: usize| report["payments"][payment]["lines"][0].clone();
        assert_eq!(action(&dry, 0)["action"], "record_payment");
        assert_eq!(action(&dry, 0)["claim_id"], json!(unpaid));
        assert_eq!(action(&dry, 1)["action"], "add_reference");
        assert_eq!(action(&dry, 1)["payment_reference"], "entered by hand");
        assert_eq!(action(&dry, 2)["action"], "review");
        assert_eq!(dry["review"].as_array().unwrap().len(), 1);
        assert_eq!(dry["review"][0]["payment_number"], "SYN-BACKFILL-PAY-3");
        assert_eq!(firm.payment_events().await, 1);

        let (status, wrote) = firm.payments(true, &notices).await;
        assert_eq!(status, StatusCode::OK, "{wrote}");
        assert_eq!(action(&wrote, 0)["written"], true);
        assert_eq!(action(&wrote, 1)["written"], true);
        assert_eq!(action(&wrote, 2)["written"], false);
        assert_eq!(firm.net_cents(unpaid).await, 7_000);
        assert_eq!(firm.net_cents(by_hand).await, 5_000, "the reference adds no cash");
        assert_eq!(firm.payment_events().await, 2);
        let referenced: Value = sqlx::query_scalar(
            "SELECT event FROM legal_plan_claim_event WHERE claim_id=$1 AND event->>'type'='payment_referenced'",
        ).bind(by_hand).fetch_one(&firm.pool).await.unwrap();
        assert_eq!(referenced["payment_number"], "SYN-BACKFILL-PAY-2");
        assert_eq!(referenced["reference"], "entered by hand");

        let events: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM legal_plan_claim_event WHERE claim_id = ANY($1)",
        ).bind([unpaid, by_hand]).fetch_one(&firm.pool).await.unwrap();
        let (status, again) = firm.payments(true, &notices).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(action(&again, 0)["action"], "already_recorded");
        assert_eq!(action(&again, 1)["action"], "already_recorded");
        assert_eq!(again["review"].as_array().unwrap().len(), 1);
        let after: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM legal_plan_claim_event WHERE claim_id = ANY($1)",
        ).bind([unpaid, by_hand]).fetch_one(&firm.pool).await.unwrap();
        assert_eq!(after, events);
        assert_eq!(firm.explanations(first).await, 1);
        assert_eq!(firm.explanations(second).await, 1);

        let forged = json!({
            "claim_id": by_hand, "event_id": Uuid::new_v4(), "occurred_on": "2026-12-05",
            "event": {"type": "payment_referenced", "reference": "entered by hand", "cents": 5_000,
                      "payment_number": "SYN-BACKFILL-PAY-9",
                      "remittance": {"claim_reference": "SYN-BACKFILL-2", "explanation_asset_id": Uuid::new_v4()}},
        });
        let (status, _) = firm.post(&format!("/app/api/projects/{second}/legal-plan-claims"), &forged).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }))
    .await;
}
