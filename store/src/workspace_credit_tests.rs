use super::*;
use crate::test_support::{
    project_brand_for_firm, seed_firm_with_new_brand, seed_project_notation, seed_project_on_firm,
    with_native_application_fixture,
};

const DOLLAR: i64 = 1_000_000;

/// A Project on a fresh Firm with an engagement notation, and its Firm.
async fn matter(db: &ApplicationStore) -> (Uuid, Uuid) {
    let tag = Uuid::new_v4().simple().to_string();
    let (firm, admin) = seed_firm_with_new_brand(db, &format!("synthetic{}", &tag[..10])).await;
    assert!(!project_brand_for_firm(db, firm).await.is_empty());
    let project = seed_project_on_firm(db, Some(firm), "Workspace credit matter").await;
    seed_project_notation(db, project.id, admin, Some("onboarding")).await;
    (firm, project.id)
}

#[tokio::test]
async fn two_parallel_reservations_cannot_both_pass_on_a_balance_that_covers_one() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        top_up(&db, &pg, firm, project, 10 * DOLLAR, "purchase-1")
            .await
            .unwrap();
        let (a, b) = tokio::join!(
            reserve(&pg, firm, project, 6 * DOLLAR, "completion-a"),
            reserve(&pg, firm, project, 6 * DOLLAR, "completion-b"),
        );
        let outcomes = [a.is_ok(), b.is_ok()];
        assert_eq!(outcomes.iter().filter(|ok| **ok).count(), 1, "{outcomes:?}");
        let refused = if a.is_ok() { b } else { a };
        assert!(matches!(
            refused,
            Err(CreditError::Insufficient {
                available_micros: 4_000_000
            })
        ));
    })
    .await;
}

#[tokio::test]
async fn settling_below_the_reservation_releases_the_difference_to_the_micro() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        top_up(&db, &pg, firm, project, 10 * DOLLAR, "purchase-1")
            .await
            .unwrap();
        let hold = reserve(&pg, firm, project, 2 * DOLLAR, "completion-1")
            .await
            .unwrap();
        assert_eq!(
            balance(&pg, firm, project)
                .await
                .unwrap()
                .available_micros(),
            8 * DOLLAR
        );
        settle(&db, &pg, firm, &hold, 7_095).await.unwrap();
        let after = balance(&pg, firm, project).await.unwrap();
        assert_eq!(after.settled_micros, 10 * DOLLAR - 7_095);
        assert_eq!(after.available_micros(), 10 * DOLLAR - 7_095);
        assert_eq!(after.display_cents(), 999);
        // A replayed settlement changes nothing; a release after it neither.
        settle(&db, &pg, firm, &hold, 7_095).await.unwrap();
        release(&pg, firm, &hold).await.unwrap();
        assert_eq!(balance(&pg, firm, project).await.unwrap(), after);
    })
    .await;
}

#[tokio::test]
async fn replaying_a_top_up_or_debit_with_the_same_key_changes_nothing() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        assert!(top_up(&db, &pg, firm, project, 10 * DOLLAR, "purchase-1")
            .await
            .unwrap());
        assert!(!top_up(&db, &pg, firm, project, 10 * DOLLAR, "purchase-1")
            .await
            .unwrap());
        assert!(debit(&db, &pg, firm, project, DOLLAR, "invoice-1")
            .await
            .unwrap());
        assert!(!debit(&db, &pg, firm, project, DOLLAR, "invoice-1")
            .await
            .unwrap());
        assert_eq!(
            balance(&pg, firm, project).await.unwrap().settled_micros,
            9 * DOLLAR
        );
        assert_eq!(
            trust_position(&db, project).await.unwrap().unearned_cents(),
            900
        );
        assert!(matches!(
            top_up(&db, &pg, firm, project, 10 * DOLLAR + 1, "purchase-2").await,
            Err(CreditError::Invalid(_))
        ));
    })
    .await;
}

#[tokio::test]
async fn an_expired_reservation_is_released_by_the_sweep() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        top_up(&db, &pg, firm, project, 10 * DOLLAR, "purchase-1")
            .await
            .unwrap();
        let hold = reserve(&pg, firm, project, 3 * DOLLAR, "completion-1")
            .await
            .unwrap();
        assert_eq!(sweep_expired(&pg, Utc::now()).await.unwrap(), 0);
        let later = hold.expires_at + Duration::seconds(1);
        assert_eq!(sweep_expired(&pg, later).await.unwrap(), 1);
        assert_eq!(sweep_expired(&pg, later).await.unwrap(), 0);
        assert_eq!(
            balance(&pg, firm, project)
                .await
                .unwrap()
                .available_micros(),
            10 * DOLLAR
        );
        assert!(matches!(
            settle(&db, &pg, firm, &hold, 1).await,
            Err(CreditError::ReservationClosed)
        ));
    })
    .await;
}

#[tokio::test]
async fn a_project_on_another_firm_cannot_read_or_move_the_balance() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        let (other_firm, _) = matter(&db).await;
        top_up(&db, &pg, firm, project, 10 * DOLLAR, "purchase-1")
            .await
            .unwrap();
        assert!(matches!(
            balance(&pg, other_firm, project).await,
            Err(CreditError::NotFound)
        ));
        assert!(matches!(
            reserve(&pg, other_firm, project, 1, "completion-1").await,
            Err(CreditError::NotFound)
        ));
        assert!(matches!(
            top_up(&db, &pg, other_firm, project, DOLLAR, "purchase-2").await,
            Err(CreditError::NotFound)
        ));
        assert_eq!(
            balance(&pg, firm, project).await.unwrap().settled_micros,
            10 * DOLLAR
        );
    })
    .await;
}

#[tokio::test]
async fn the_credit_balance_equals_the_unearned_workspace_funds_in_trust() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        top_up(&db, &pg, firm, project, 10 * DOLLAR, "purchase-1")
            .await
            .unwrap();
        // Sub-cent debits: trust draws a cent only as the rounded-down
        // balance falls past one.
        for (n, cost) in [7_095_i64, 2_000, 950, 12_345].into_iter().enumerate() {
            let hold = reserve(&pg, firm, project, DOLLAR, &format!("completion-{n}"))
                .await
                .unwrap();
            settle(&db, &pg, firm, &hold, cost).await.unwrap();
            let credit = balance(&pg, firm, project).await.unwrap();
            let trust = trust_position(&db, project).await.unwrap();
            assert_eq!(trust.unearned_cents(), credit.display_cents());
        }
        top_up(&db, &pg, firm, project, 10 * DOLLAR, "purchase-2")
            .await
            .unwrap();
        let credit = balance(&pg, firm, project).await.unwrap();
        let trust = trust_position(&db, project).await.unwrap();
        assert_eq!(trust.deposited_cents, 2_000);
        assert_eq!(credit.settled_micros, 20 * DOLLAR - 22_390);
        assert_eq!(trust.unearned_cents(), credit.display_cents());
        assert_eq!(trust.unearned_cents(), 1_997);
    })
    .await;
}

#[tokio::test]
async fn closing_pays_the_outstanding_invoice_first_and_refunds_the_rest_once() {
    use crate::matter_invoices::{self, NewRecord, Source, Status};
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        top_up(&db, &pg, firm, project, 4 * DOLLAR, "purchase-1")
            .await
            .unwrap();
        let invoice = matter_invoices::record(
            project,
            None,
            &NewRecord {
                source: Source::Other,
                external_id: "synthetic-invoice-1".into(),
                amount_cents: 300,
                currency: "USD".into(),
                status: Status::Sent,
                reference: None,
                issued_on: None,
                due_on: None,
                payer: None,
                memo: None,
                client_visible: true,
                receipt_document_id: None,
            },
        )
        .await
        .unwrap();
        let today = Utc::now().date_naive();
        let closed = close_out(&db, &pg, firm, project, today).await.unwrap();
        assert_eq!(
            closed,
            CloseOut {
                applied_cents: 300,
                refunded_cents: 100
            }
        );
        let paid = matter_invoices::find(project, invoice.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(paid.balance_due_cents(), 0);
        assert_eq!(balance(&pg, firm, project).await.unwrap().settled_micros, 0);
        let trust = trust_position(&db, project).await.unwrap();
        assert_eq!(trust.unearned_cents(), 0);
        let again = close_out(&db, &pg, firm, project, today).await.unwrap();
        assert_eq!(again.refunded_cents, 0);
        assert_eq!(
            matter_invoices::payments(invoice.id).await.unwrap().len(),
            1
        );
    })
    .await;
}

#[tokio::test]
async fn the_month_book_reports_a_one_cent_difference_between_credit_and_trust() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        let (quiet_firm, quiet) = matter(&db).await;
        let from = Utc::now() - Duration::minutes(1);
        for (firm, project) in [(firm, project), (quiet_firm, quiet)] {
            top_up(&db, &pg, firm, project, 10 * DOLLAR, "purchase-1")
                .await
                .unwrap();
            let hold = reserve(&pg, firm, project, DOLLAR, "completion-1")
                .await
                .unwrap();
            settle(&db, &pg, firm, &hold, 25_000).await.unwrap();
        }
        // A credit movement with no trust posting: the ledgers now differ by a cent.
        sqlx::query(
            "INSERT INTO workspace_credit_movement (id, project_id, kind, amount_micros, idempotency_key) \
             VALUES ($1, $2, 'adjustment', 10000, 'unposted')",
        )
        .bind(Uuid::now_v7())
        .bind(project)
        .execute(&pg.0)
        .await
        .unwrap();
        let to = Utc::now() + Duration::minutes(1);
        let period = Utc::now().format("%Y-%m").to_string();
        let book = month_book(&db, &pg, &period, (from, to)).await.unwrap();
        assert_eq!(
            book.mismatches,
            vec![Mismatch {
                project_id: project,
                credit_cents: 998,
                trust_unearned_cents: 997,
            }]
        );
        assert_eq!(book.completion_debit_micros, 50_000);
        assert_eq!(book.debit_trust_cents, 6);
        assert_eq!(book.trust_draw_cents, book.debit_trust_cents);
    })
    .await;
}

#[tokio::test]
async fn the_month_book_prices_each_sku_class_rounded_up_once_per_model() {
    use crate::matter_workspace::{record_usage, NewWorkspaceUsage, UsageRates};

    with_native_application_fixture(|db, pg| async move {
        let (_, project) = matter(&db).await;
        let person = crate::persons::create(
            &db,
            &crate::persons::NewPerson::with_role(
                "Synthetic usage person",
                "usage-person@example.test",
                crate::persons::Role::Client,
            ),
        )
        .await
        .unwrap();
        let period = Utc::now().format("%Y-%m").to_string();
        // Two 0.4-micro input completions round to 1 micro together, not 2 apart.
        let mut fractional = NewWorkspaceUsage {
            project_id: project,
            person_id: person.id,
            period: period.clone(),
            model: "alpha".into(),
            input_tokens: 1,
            output_tokens: 0,
            cache_write_5m_tokens: 0,
            cache_write_1h_tokens: 0,
            cache_read_tokens: 0,
            rates: UsageRates {
                input: 400_000,
                ..UsageRates::default()
            },
            cost_micros: 1,
        };
        record_usage(&pg, &fractional).await.unwrap();
        record_usage(&pg, &fractional).await.unwrap();
        fractional.model = "beta".into();
        fractional.input_tokens = 0;
        fractional.rates.input = 0;
        fractional.output_tokens = 1;
        fractional.rates.output = 1_000_000;
        fractional.cache_write_5m_tokens = 1;
        fractional.rates.cache_write_5m = 300_000;
        fractional.cache_write_1h_tokens = 1;
        fractional.rates.cache_write_1h = 400_000;
        fractional.cache_read_tokens = 1;
        fractional.rates.cache_read = 1_500_000;
        record_usage(&pg, &fractional).await.unwrap();
        fractional.period = "2020-01".into();
        fractional.input_tokens = 9_000_000;
        record_usage(&pg, &fractional).await.unwrap();

        let from = Utc::now() - Duration::minutes(1);
        let to = Utc::now() + Duration::minutes(1);
        let book = month_book(&db, &pg, &period, (from, to)).await.unwrap();
        assert_eq!(
            book.usage,
            vec![
                ModelUsage {
                    model: "alpha".into(),
                    input_micros: 1,
                    output_micros: 0,
                    cache_write_micros: 0,
                    cache_read_micros: 0,
                },
                ModelUsage {
                    model: "beta".into(),
                    input_micros: 0,
                    output_micros: 1,
                    cache_write_micros: 1,
                    cache_read_micros: 2,
                },
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn transfer_to_personal_project_posts_equal_trust_legs_once() {
    use crate::participation::{AddParticipantCommand, DriActor, DriRequest};
    use crate::projects::DriSide;

    with_native_application_fixture(|db, pg| async move {
        let (firm, source) = matter(&db).await;
        let brand = project_brand_for_firm(&db, firm).await;
        let owner = crate::persons::create(
            &db,
            &crate::persons::NewPerson::with_role(
                "Synthetic balance owner",
                "balance-owner@example.test",
                crate::persons::Role::Client,
            ),
        ).await.unwrap();
        crate::participation::add_participant(&db, &AddParticipantCommand {
            project_id: source,
            person_id: owner.id,
            dri: DriRequest::Designate(DriSide::Client),
            actor: DriActor::System,
        }).await.unwrap();
        crate::entity_types::find_or_create(&db, "Human").await.unwrap();
        for (name, code, kind) in [("United States", "US", "country"), ("Nevada", "NV", "state")] {
            crate::jurisdictions::create(
                &db,
                &crate::jurisdictions::NewJurisdiction::new(name, code, kind),
            ).await.unwrap();
        }
        sqlx::query("UPDATE project SET jurisdiction_id=(SELECT id FROM jurisdiction WHERE code='NV') WHERE id=$1")
            .bind(source).execute(pg.pool()).await.unwrap();
        top_up(&db, &pg, firm, source, 10 * DOLLAR, "fixture-transfer-funds").await.unwrap();
        let destination = crate::personal_projects::ensure_credit_project(&pg, owner.id, firm, &brand)
            .await.unwrap();

        assert_eq!(transfer_to_personal_project(&pg, firm, source, destination).await.unwrap(), 10 * DOLLAR);
        assert_eq!(transfer_to_personal_project(&pg, firm, source, destination).await.unwrap(), 0);
        assert_eq!(balance(&pg, firm, source).await.unwrap().settled_micros, 0);
        assert_eq!(balance(&pg, firm, destination).await.unwrap().settled_micros, 10 * DOLLAR);
        let outgoing = trust::movements_for_project(&db, source).await.unwrap().pop().unwrap();
        let incoming = trust::movements_for_project(&db, destination).await.unwrap().pop().unwrap();
        assert_eq!(outgoing.usd_value_cents, 1_000);
        assert_eq!(incoming.usd_value_cents, 1_000);
        assert_eq!(outgoing.from_account, incoming.from_account);
        assert_eq!(outgoing.to_account, incoming.to_account);
        assert_eq!(outgoing.external_ref, incoming.external_ref);
        assert_eq!(trust_position(&db, source).await.unwrap().held_cents(), 0);
        assert_eq!(trust_position(&db, destination).await.unwrap().held_cents(), 1_000);
    }).await;
}

#[tokio::test]
async fn negative_and_uncovered_amounts_are_refused_and_a_replayed_reservation_returns_itself() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        assert!(matches!(
            debit(&db, &pg, firm, project, -1, "negative").await,
            Err(CreditError::Invalid(_))
        ));
        assert!(matches!(
            reserve(&pg, firm, project, -1, "negative").await,
            Err(CreditError::Invalid(_))
        ));
        assert!(matches!(
            refund(&db, &pg, firm, project, DOLLAR, "refund-without-funds").await,
            Err(CreditError::Insufficient {
                available_micros: 0
            })
        ));
        assert!(matches!(
            transfer_to_personal_project(&pg, firm, project, project).await,
            Err(CreditError::Invalid(_))
        ));

        top_up(&db, &pg, firm, project, 5 * DOLLAR, "purchase-1")
            .await
            .unwrap();
        let hold = reserve(&pg, firm, project, DOLLAR, "completion-1")
            .await
            .unwrap();
        let replay = reserve(&pg, firm, project, DOLLAR, "completion-1")
            .await
            .unwrap();
        assert_eq!(
            (replay.id, replay.amount_micros),
            (hold.id, hold.amount_micros)
        );
        assert!(matches!(
            settle(&db, &pg, firm, &hold, 2 * DOLLAR).await,
            Err(CreditError::Invalid(_))
        ));
        assert!(matches!(
            settle(&db, &pg, firm, &hold, -1).await,
            Err(CreditError::Invalid(_))
        ));
        release(&pg, firm, &hold).await.unwrap();
        assert_eq!(
            balance(&pg, firm, project)
                .await
                .unwrap()
                .available_micros(),
            5 * DOLLAR
        );
        assert!(refund(&db, &pg, firm, project, 5 * DOLLAR, "close-refund")
            .await
            .unwrap());
        assert_eq!(balance(&pg, firm, project).await.unwrap().settled_micros, 0);
    })
    .await;
}

#[tokio::test]
async fn a_transfer_waits_for_an_eligible_pair_settled_charges_and_a_single_reviewed_balance() {
    use crate::participation::{AddParticipantCommand, DriActor, DriRequest};
    use crate::projects::DriSide;

    with_native_application_fixture(|db, pg| async move {
        let (firm, source) = matter(&db).await;
        let brand = project_brand_for_firm(&db, firm).await;
        let owner = crate::persons::create(
            &db,
            &crate::persons::NewPerson::with_role(
                "Synthetic balance owner",
                "pending-balance-owner@example.test",
                crate::persons::Role::Client,
            ),
        )
        .await
        .unwrap();
        let lead = AddParticipantCommand {
            project_id: source,
            person_id: owner.id,
            dri: DriRequest::Designate(DriSide::Client),
            actor: DriActor::System,
        };
        crate::participation::add_participant(&db, &lead)
            .await
            .unwrap();
        crate::entity_types::find_or_create(&db, "Human")
            .await
            .unwrap();
        for (name, code, kind) in [
            ("United States", "US", "country"),
            ("Nevada", "NV", "state"),
        ] {
            let jurisdiction = crate::jurisdictions::NewJurisdiction::new(name, code, kind);
            crate::jurisdictions::create(&db, &jurisdiction)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE project SET jurisdiction_id=(SELECT id FROM jurisdiction WHERE code='NV') WHERE id=$1")
            .bind(source)
            .execute(pg.pool())
            .await
            .unwrap();
        let destination =
            crate::personal_projects::ensure_credit_project(&pg, owner.id, firm, &brand)
                .await
                .unwrap();
        let transfer = |firm, to| transfer_to_personal_project(&pg, firm, source, to);

        let elsewhere = transfer(Uuid::now_v7(), destination).await;
        assert!(matches!(elsewhere, Err(CreditError::NotFound)));
        let sibling = seed_project_on_firm(&db, Some(firm), "Workspace credit sibling").await;
        let ineligible = transfer(firm, sibling.id).await;
        assert!(matches!(ineligible, Err(CreditError::Invalid(_))));
        assert_eq!(transfer(firm, destination).await.unwrap(), 0);

        top_up(&db, &pg, firm, source, 10 * DOLLAR, "fixture-pending-funds")
            .await
            .unwrap();
        let hold = reserve(&pg, firm, source, DOLLAR, "fixture-pending-charge")
            .await
            .unwrap();
        let pending = transfer(firm, destination).await;
        assert!(matches!(
            pending,
            Err(CreditError::Invalid("wait for pending charges and top-ups to settle"))
        ));
        release(&pg, firm, &hold).await.unwrap();

        // Each Project holds a fraction of a cent, and together they make one.
        top_up(&db, &pg, firm, destination, DOLLAR, "fixture-own-funds")
            .await
            .unwrap();
        for (project, key) in [(source, "part-a"), (destination, "part-b")] {
            debit(&db, &pg, firm, project, 4_000, key).await.unwrap();
        }
        let fractional = transfer(firm, destination).await;
        assert!(matches!(
            fractional,
            Err(CreditError::Invalid("reconcile fractional-cent credit before transferring"))
        ));
        for (project, key) in [(source, "rest-a"), (destination, "rest-b")] {
            debit(&db, &pg, firm, project, 6_000, key).await.unwrap();
        }
        assert_eq!(
            transfer(firm, destination).await.unwrap(),
            10 * DOLLAR - 10_000
        );

        // Chat usage on the personal Project settles against its own trust.
        let hold = reserve(&pg, firm, destination, DOLLAR, "fixture-chat")
            .await
            .unwrap();
        settle(&db, &pg, firm, &hold, 20_000).await.unwrap();
        let left = balance(&pg, firm, destination).await.unwrap();
        assert_eq!(left.settled_micros, 11 * DOLLAR - 40_000);
        let trust = trust_position(&db, destination).await.unwrap();
        assert_eq!(trust.held_cents(), left.settled_micros / 10_000);

        top_up(&db, &pg, firm, source, DOLLAR, "fixture-later-funds")
            .await
            .unwrap();
        let later = transfer(firm, destination).await;
        assert!(matches!(
            later,
            Err(CreditError::Invalid("a new balance requires separate reconciliation"))
        ));
    })
    .await;
}

#[tokio::test]
async fn a_trust_leg_naming_another_matter_is_an_error_and_not_a_balance() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        for key in ["purchase-1", "purchase-2"] {
            top_up(&db, &pg, firm, project, 10 * DOLLAR, key)
                .await
                .unwrap();
        }
        let foreign = Movement::deposit(Uuid::new_v4(), "USD", "0.01", 1, Utc::now().to_rfc3339())
            .with_phase(TRUST_PHASE);
        sqlx::raw_sql("ALTER TABLE notation_event DISABLE TRIGGER USER")
            .execute(pg.pool())
            .await
            .unwrap();
        let rewritten = sqlx::query(
            "UPDATE notation_event SET payload=$1 WHERE id=(SELECT id FROM notation_event
             WHERE machine_kind=$2 ORDER BY id DESC LIMIT 1)",
        )
        .bind(serde_json::to_string(&foreign).unwrap())
        .bind(trust::MACHINE_TRUST_LEDGER)
        .execute(pg.pool())
        .await
        .unwrap();
        assert_eq!(rewritten.rows_affected(), 1);
        assert!(matches!(
            trust_position(&db, project).await,
            Err(CreditError::Trust(_))
        ));
    })
    .await;
}

#[tokio::test]
async fn credit_without_an_engagement_has_no_trust_ledger_to_land_in() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, _) = seed_firm_with_new_brand(&db, "syntheticanchor").await;
        let project = seed_project_on_firm(&db, Some(firm), "Unengaged matter").await;
        assert!(matches!(
            top_up(&db, &pg, firm, project.id, DOLLAR, "purchase-1").await,
            Err(CreditError::NoTrustAnchor)
        ));
        // The engagement can be gone by the time a settled movement posts.
        let settled = Settled {
            id: Uuid::now_v7(),
            trust_cents: 100,
            created: true,
        };
        assert!(matches!(
            post_trust(&db, project.id, "top_up", &settled).await,
            Err(CreditError::NoTrustAnchor)
        ));
    })
    .await;
}

#[tokio::test]
async fn a_close_out_that_fails_partway_finishes_on_the_next_run() {
    use crate::matter_invoices::{self, NewRecord, Source, Status};
    with_native_application_fixture(|db, pg| async move {
        let (firm, project) = matter(&db).await;
        top_up(&db, &pg, firm, project, 4 * DOLLAR, "purchase-1")
            .await
            .unwrap();
        for number in 1..=2 {
            matter_invoices::record(
                project,
                None,
                &NewRecord {
                    source: Source::Other,
                    external_id: format!("synthetic-invoice-{number}"),
                    amount_cents: 400,
                    currency: "USD".into(),
                    status: Status::Sent,
                    reference: None,
                    issued_on: None,
                    due_on: None,
                    payer: None,
                    memo: None,
                    client_visible: true,
                    receipt_document_id: None,
                },
            )
            .await
            .unwrap();
        }
        let checks = crate::closeout_checks::for_projects(&db, &pg, &[project])
            .await
            .unwrap();
        assert!(!checks[&project].billing_complete);
        assert!(!checks[&project].billing_open.is_empty());

        let today = Utc::now().date_naive();
        crate::fault_sweep_tests::sweep(&pg, "close-out", move |db, pg| async move {
            close_out(&db, &pg, firm, project, today).await.is_err()
        })
        .await;
        // The credit covers one invoice; the other stays owed.
        let due: i64 = matter_invoices::for_projects(&db, &[project])
            .await
            .unwrap()
            .iter()
            .map(matter_invoices::MatterInvoice::balance_due_cents)
            .sum();
        assert_eq!(due, 400);
        assert_eq!(balance(&pg, firm, project).await.unwrap().settled_micros, 0);
    })
    .await;
}

#[test]
fn a_trust_ledger_refusal_keeps_its_reason() {
    let refused = trust::TrustLedgerError::MixedProjects {
        expected_project_id: Uuid::from_u128(1),
        actual_project_id: Uuid::from_u128(2),
    };
    let reason = refused.to_string();
    let error = CreditError::from(Box::new(refused));
    assert_eq!(error.to_string(), format!("trust ledger: {reason}"));
}
