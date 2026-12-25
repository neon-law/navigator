use super::*;

pub(super) fn date(value: &str) -> NaiveDate {
    value.parse().unwrap()
}

pub(super) fn claim(service: Service, authorization: Option<Authorization>) -> Work {
    Work {
        service,
        benefit: "SYNTHETIC".into(),
        performed_on: date("2026-11-01"),
        attorney_minutes: Some(90),
        time_entry_ids: Vec::new(),
        authorization,
    }
}

#[test]
fn legal_ease_cap_excludes_pending_minutes_and_arag_requires_its_own_service_path() {
    let work = claim(
        Service::LegalEasePaymentAuthorization,
        Some(Authorization::CappedHours {
            reference: "sample-authorization".into(),
            rate_cents_per_hour: 12_000,
            covered_minutes: 60,
            pending_minutes: 30,
        }),
    );
    assert_eq!(work.estimate().unwrap(), Some(12_000));
    assert!(work.validate("ARAG", date("2026-11-21"), false).is_err());
    assert!(work
        .validate("LegalEASE", date("2026-11-21"), false)
        .is_ok());
    assert_eq!(
        claim(Service::AragAdviceOnly, None).estimate().unwrap(),
        None
    );
    let fixed = claim(
        Service::LegalEaseLegalGuard,
        Some(Authorization::FixedFee {
            reference: "sample-written-fixed-fee".into(),
            cents: 9_500,
        }),
    );
    assert_eq!(fixed.estimate().unwrap(), Some(9_500));
    assert!(fixed
        .validate("Legal Ease", date("2026-11-21"), false)
        .is_ok());
    assert!(fixed
        .validate("Legal Ease ARAG", date("2026-11-21"), false)
        .is_err());
}

#[test]
fn approved_outstanding_uses_net_cash_and_denial_preserves_the_partial_payment() {
    let mut claim = ClaimState::new(claim(
        Service::AragAdviceOnly,
        Some(Authorization::FixedFee {
            reference: "sample-benefit".into(),
            cents: 12_000,
        }),
    ));
    let now = date("2026-11-21");
    claim.apply(now, &Event::Prepared).unwrap();
    claim
        .apply(
            now,
            &Event::Submission {
                provider_reference: Some("sample-claim".into()),
                sent_message_id: None,
                claimed_cents: None,
            },
        )
        .unwrap();
    assert_eq!(claim.claimed_cents, None);
    assert_eq!(claim.outstanding(), None);
    assert_eq!(claim.net_cents, 0);
    claim
        .apply(
            now,
            &Event::Approval {
                reference: "sample-approval".into(),
                cents: 10_000,
            },
        )
        .unwrap();
    claim
        .apply(
            now,
            &Event::Payment {
                reference: "sample-payment".into(),
                cents: 5_000,
                remittance: None,
            },
        )
        .unwrap();
    claim
        .apply(
            now,
            &Event::Reversal {
                reference: "sample-refund".into(),
                cents: 1_000,
            },
        )
        .unwrap();
    assert_eq!(claim.outstanding(), Some(6_000));
    assert_eq!(claim.net_cents, 4_000);
    claim
        .apply(
            now,
            &Event::Denial {
                reference: "sample-denial".into(),
            },
        )
        .unwrap();
    assert_eq!(claim.outstanding(), None);
    assert_eq!(claim.net_cents, 4_000);
    claim
        .apply(
            now,
            &Event::Correction {
                provider_reference: "sample-correction".into(),
                claimed_cents: Some(6_000),
            },
        )
        .unwrap();
    assert_eq!(claim.net_cents, 4_000);
    assert_eq!(claim.outstanding(), None);
}

#[test]
fn the_rate_includes_unpaid_work_and_reports_cash_with_unknown_time_separately() {
    let now = date("2026-11-21");
    let row = |minutes, net_cents| {
        let mut work = claim(Service::AragRepresentation, None);
        work.attorney_minutes = minutes;
        let mut state = ClaimState::new(work);
        state.net_cents = net_cents;
        ReviewRow {
            id: Uuid::new_v4(),
            code: "sample-matter".into(),
            plan: "ARAG".into(),
            state: Json(state),
            recorded_this_week: true,
            net_collected_this_week_cents: net_cents,
            closed_on: None,
            filing_rule: None,
        }
    };
    let worklist = summarize(
        now,
        vec![row(Some(60), 12_000), row(Some(60), 0), row(None, 500)],
        true,
    )
    .unwrap();
    let plan = &worklist.plans["ARAG"];
    assert_eq!(plan.attorney_minutes, 120);
    assert_eq!(plan.net_collected_cents, 12_500);
    assert_eq!(plan.net_collected_without_attorney_time_cents, 500);
    assert_eq!(plan.net_collected_per_attorney_hour_cents, Some(6_000));
    assert_eq!(plan.net_collected_this_week_cents, 12_500);
    assert_eq!(plan.claims_missing_attorney_time, 1);
    // Cash with no known time has no hourly rate.
    let untimed = summarize(now, vec![row(None, 500)], true).unwrap();
    let plan = &untimed.plans["ARAG"];
    assert_eq!(plan.net_collected_per_attorney_hour_cents, None);
}

#[test]
fn a_receipt_establishes_submission_without_pricing_missing_coverage() {
    let on = date("2026-11-21");
    let mut state = ClaimState::new(claim(Service::AragAdviceOnly, None));
    assert!(state.apply(on, &Event::Prepared).is_err());
    state
        .apply(
            on,
            &Event::Submission {
                provider_reference: Some("sample-claim".into()),
                sent_message_id: None,
                claimed_cents: None,
            },
        )
        .unwrap();
    assert_eq!(state.stage, Stage::Submitted);
    assert_eq!(state.claimed_cents, None);
    assert_eq!(state.net_cents, 0);
    state
        .apply(
            on,
            &Event::Payment {
                reference: "example-payment".into(),
                cents: 2_000,
                remittance: None,
            },
        )
        .unwrap();
    state
        .apply(
            on,
            &Event::Reversal {
                reference: "example-reversal".into(),
                cents: 2_000,
            },
        )
        .unwrap();
    assert_eq!(state.net_cents, 0);
}

#[test]
fn filing_review_groups_verified_unfiled_work_by_carrier() {
    let today = date("2026-11-21");
    let fixed = Some(Authorization::FixedFee {
        reference: "sample-benefit".into(),
        cents: 8_050,
    });
    let arag = claim(Service::AragAdviceOnly, fixed);
    let legal_ease = claim(
        Service::LegalEasePaymentAuthorization,
        Some(Authorization::CappedHours {
            reference: "sample-approval".into(),
            rate_cents_per_hour: 12_000,
            covered_minutes: 60,
            pending_minutes: 30,
        }),
    );
    let row = |plan: &str, work, stage| {
        let mut state = ClaimState::new(work);
        state.stage = stage;
        ReviewRow {
            id: Uuid::new_v4(),
            code: "sample-matter".into(),
            plan: plan.into(),
            state: Json(state),
            recorded_this_week: true,
            net_collected_this_week_cents: 0,
            closed_on: None,
            filing_rule: None,
        }
    };
    let report = summarize(
        today,
        vec![
            row("ARAG Group Legal", arag.clone(), Stage::Completed),
            row("ARAG", arag.clone(), Stage::Prepared),
            row("ARAG", arag, Stage::Submitted),
            row("Legal Ease", legal_ease, Stage::Prepared),
            row(
                "Legal Ease",
                claim(Service::LegalEaseLegalGuard, None),
                Stage::Completed,
            ),
        ],
        false,
    )
    .unwrap();
    let json = serde_json::to_value(report).unwrap();
    let totals = |count, cents| {
        serde_json::json!({
            "eligible_unsubmitted_count": count, "eligible_unsubmitted_cents": cents
        })
    };
    assert_eq!(json["filing_review"]["ARAG"], totals(2, 16_100));
    assert_eq!(json["filing_review"]["LegalEASE"], totals(1, 12_000));
    assert_eq!(json["plans"]["Legal Ease"]["needs_verification_count"], 1);
    assert_eq!(
        json["plans"]["ARAG Group Legal"]["eligible_unsubmitted_cents"],
        8_050
    );
    // A total past what the worklist can hold is an error, not a wrapped figure.
    let mut largest = claim(
        Service::LegalEasePaymentAuthorization,
        Some(Authorization::CappedHours {
            reference: "sample".into(),
            rate_cents_per_hour: i32::MAX,
            covered_minutes: i32::MAX,
            pending_minutes: 0,
        }),
    );
    largest.attorney_minutes = Some(i32::MAX);
    let rows = (0..130)
        .map(|_| row("Legal Ease", largest.clone(), Stage::Completed))
        .collect();
    assert!(matches!(
        summarize(today, rows, false),
        Err(ClaimError::Invalid("filing review total is too large"))
    ));
    let empty = serde_json::to_value(summarize(today, vec![], false).unwrap()).unwrap();
    assert_eq!(empty["filing_review"]["ARAG"], totals(0, 0));
    assert_eq!(empty["filing_review"]["LegalEASE"], totals(0, 0));
}

#[test]
fn configured_claim_uses_the_benefit_trigger_and_filing_window() {
    let mut work = claim(
        Service::LegalEasePaymentAuthorization,
        Some(Authorization::CappedHours {
            reference: "synthetic-authorization".into(),
            rate_cents_per_hour: 100,
            covered_minutes: 120,
            pending_minutes: 15,
        }),
    );
    let mut rule = FilingRule {
        benefit_code: work.benefit.clone(),
        effective_on: date("2026-10-01"),
        trigger: FilingTrigger::HoursExhaustedOrMatterClosed,
        filing_window_days: Some(30),
        filing_destination: "https://plan.example/claims".into(),
        filer: "Handling lawyer".into(),
    };
    assert_eq!(
        work.filing(Some(&rule), None, date("2026-11-02"))
            .unwrap()
            .status,
        FilingStatus::Accruing
    );
    let closed = Some(date("2026-11-03"));
    let filing = work
        .filing(Some(&rule), closed, date("2026-11-03"))
        .unwrap();
    assert_eq!(filing.status, FilingStatus::Ready);
    assert_eq!(filing.due_on, Some(date("2026-12-03")));
    assert_eq!(
        work.filing(Some(&rule), closed, date("2026-12-04"))
            .unwrap()
            .status,
        FilingStatus::Expired
    );
    work.attorney_minutes = Some(120);
    assert_eq!(
        work.filing(Some(&rule), closed, date("2026-12-01"))
            .unwrap()
            .due_on,
        Some(date("2026-12-01"))
    );
    rule.trigger = FilingTrigger::ServiceCompleted;
    work.authorization = None;
    assert_eq!(
        work.filing(Some(&rule), None, date("2026-11-02"))
            .unwrap()
            .status,
        FilingStatus::VerifyTerms
    );
}

#[test]
fn manual_service_requires_a_configured_benefit_without_overriding_named_carrier_paths() {
    let mut work = claim(Service::Manual, None);
    let today = date("2026-11-02");
    assert!(work.validate("Example Plan", today, false).is_err());
    assert!(work.validate("Example Plan", today, true).is_ok());
    assert!(work.validate("ARAG", today, true).is_err());
    work.service = Service::AragRepresentation;
    assert!(work.validate("Example Plan", today, true).is_err());
}

#[test]
fn an_email_filed_claim_is_submitted_by_its_sent_message_and_takes_a_reference_later() {
    let mut state = ClaimState::new(claim(
        Service::LegalEaseLegalGuard,
        Some(Authorization::FixedFee {
            reference: "sample-benefit".into(),
            cents: 12_000,
        }),
    ));
    let on = date("2026-11-21");
    state.apply(on, &Event::Prepared).unwrap();
    let packet = Event::PacketFiled {
        asset_id: Uuid::nil(),
        sha256: "0".repeat(64),
    };
    state.apply(on, &packet).unwrap();
    assert_eq!(state.packet_asset_id, Some(Uuid::nil()));
    assert!(matches!(
        Event::Submission {
            provider_reference: None,
            sent_message_id: None,
            claimed_cents: None,
        }
        .reference(),
        Err(ClaimError::Invalid(_))
    ));
    let emailed = Event::Submission {
        provider_reference: None,
        sent_message_id: Some("18c0ffee".into()),
        claimed_cents: Some(12_000),
    };
    assert_eq!(
        emailed.reference().unwrap(),
        Some(("claim", "message:18c0ffee".to_owned()))
    );
    state.apply(on, &emailed).unwrap();
    let billing = state.billing(Uuid::nil(), "synthetic").unwrap();
    assert_eq!(billing.status, "submitted");
    assert_eq!(
        billing.next_action.as_deref(),
        Some("Check provider decision or payment")
    );
    assert_eq!(state.provider_reference, None);
    assert_eq!(state.sent_message_id.as_deref(), Some("18c0ffee"));
    let reference = Event::ProviderReference {
        provider_reference: "sample-claim".into(),
    };
    state.apply(on, &reference).unwrap();
    assert_eq!(state.provider_reference.as_deref(), Some("sample-claim"));
    assert!(
        state.apply(on, &reference).is_err(),
        "one reference per claim"
    );
    state
        .apply(
            on,
            &Event::Denial {
                reference: "sample-denial".into(),
            },
        )
        .unwrap();
    assert!(
        state.apply(on, &packet).is_err(),
        "no packet after a denial"
    );
    // Older rows without the new fields still read.
    let stored: ClaimState = serde_json::from_value(serde_json::json!({
        "work": serde_json::to_value(&state.work).unwrap(), "stage": "submitted",
        "provider_reference": "older", "submitted_on": "2026-11-21", "claimed_cents": null,
        "approved_cents": null, "net_cents": 0,
    }))
    .unwrap();
    assert_eq!(stored.sent_message_id, None);
    let older: Event = serde_json::from_value(serde_json::json!({
        "type": "submission", "provider_reference": "older", "claimed_cents": null,
    }))
    .unwrap();
    assert!(matches!(
        older,
        Event::Submission {
            provider_reference: Some(_),
            ..
        }
    ));
}

#[tokio::test]
async fn events_owned_by_their_own_commands_and_changes_without_a_plan_case_are_refused() {
    crate::test_support::with_postgres(async {
        let db = crate::application_store::ApplicationStore::uninitialized();
        let (firm, actor) =
            crate::test_support::seed_firm_with_new_brand(&db, "synthetic-claims").await;
        let project = crate::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic Claim")
            .await
            .id;
        let pg = PostgresDb::application().await.unwrap();
        let today = Utc::now().date_naive();
        let attempt = |project, occurred_on, event| {
            let change = Change {
                claim_id: Uuid::new_v4(),
                event_id: Uuid::new_v4(),
                occurred_on,
                event,
            };
            record(&pg, project, firm, actor, chrono_tz::UTC, change)
        };
        let asset_id = Uuid::new_v4();
        let sha256 = "0".repeat(64);
        let remittance = RemittanceLine {
            claim_reference: "sample-claim".into(),
            explanation_asset_id: asset_id,
            notice_message_id: None,
        };
        let owned_elsewhere = [
            (
                Event::PacketFiled {
                    asset_id,
                    sha256: sha256.clone(),
                },
                "billing packet",
            ),
            (
                Event::ReceiptFiled {
                    asset_id,
                    sha256,
                    provider_reference: "sample-claim".into(),
                    message_id: None,
                },
                "billing receipt",
            ),
            (
                Event::Payment {
                    reference: "sample-payment".into(),
                    cents: 5_000,
                    remittance: Some(remittance),
                },
                "payments match",
            ),
        ];
        for (event, command) in owned_elsewhere {
            assert!(matches!(
                attempt(project, today, event).await,
                Err(ClaimError::Invalid(message)) if message.contains(command)
            ));
        }
        assert!(matches!(
            attempt(project, today + Days::new(1), Event::Prepared).await,
            Err(ClaimError::Invalid("event date is in the future"))
        ));

        // A Project without a plan case holds no claim to change and cannot open one.
        let work = claim(Service::AragAdviceOnly, None);
        for event in [Event::Prepared, Event::WorkRecorded { work }] {
            assert!(matches!(
                attempt(project, today, event).await,
                Err(ClaimError::NotFound)
            ));
        }
        assert!(matches!(
            attempt(Uuid::new_v4(), today, Event::Prepared).await,
            Err(ClaimError::NotFound)
        ));
        assert!(list(&pg, project, firm).await.unwrap().is_empty());
    })
    .await;
}

/// A Firm's Project linked to its ARAG plan case `SYNTHETIC-7`.
async fn plan_case(brand: &str) -> (PostgresDb, Uuid, Uuid, Uuid, Uuid) {
    let db = crate::application_store::ApplicationStore::uninitialized();
    let (firm, actor) = crate::test_support::seed_firm_with_new_brand(&db, brand).await;
    let project = crate::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic Plan Case")
        .await
        .id;
    let pg = PostgresDb::application().await.unwrap();
    let plan_id: Uuid = sqlx::query_scalar(
        "INSERT INTO legal_plan (firm_id,name,acceptance_sla_hours,turnaround_sla_days)
         VALUES ($1,'ARAG',24,7) RETURNING id",
    )
    .bind(firm)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE project SET legal_plan_id=$1, plan_case_number='SYNTHETIC-7' WHERE id=$2")
        .bind(plan_id)
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
    (pg, firm, actor, project, plan_id)
}

fn fixed_fee_work(performed_on: NaiveDate) -> Work {
    let authorization = Authorization::FixedFee {
        reference: "sample-fixed-fee".into(),
        cents: 12_000,
    };
    let mut work = claim(Service::AragRepresentation, Some(authorization));
    work.performed_on = performed_on;
    work
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Exercise the filing, retry, receipt and payment through their public entry points.
async fn grouped_plan_work_has_one_filing_receipt_and_payment() {
    crate::test_support::with_postgres(async {
        let (pg, firm, actor, project, plan) = plan_case("synthetic-grouping").await;
        let today = Utc::now().date_naive();
        let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let record_for = |project, claim_id, event| {
            record(
                &pg,
                project,
                firm,
                actor,
                chrono_tz::UTC,
                Change {
                    claim_id,
                    event_id: Uuid::new_v4(),
                    occurred_on: today,
                    event,
                },
            )
        };
        for claim_id in ids {
            let work = fixed_fee_work(today);
            record_for(project, claim_id, Event::WorkRecorded { work })
                .await
                .unwrap();
            record_for(project, claim_id, Event::Prepared)
                .await
                .unwrap();
        }
        let submit = |cents| Event::Submission {
            provider_reference: Some("SAMPLE-GROUP".into()),
            sent_message_id: None,
            claimed_cents: Some(cents),
        };
        record_for(project, ids[0], submit(1_000)).await.unwrap();
        assert!(matches!(
            record_for(project, ids[1], submit(2_000)).await,
            Err(ClaimError::Duplicate)
        ));
        let group = |claimed_cents, allocations| Event::GroupSubmission {
            provider_reference: "SAMPLE-GROUP".into(),
            claimed_cents,
            allocations,
        };
        let allocations = BTreeMap::from([(ids[0], 1_000), (ids[1], 2_000), (ids[2], 3_000)]);
        assert!(matches!(
            record_for(project, ids[0], group(7_000, allocations.clone())).await,
            Err(ClaimError::Invalid(_))
        ));
        let bad_member = BTreeMap::from([(ids[0], 1_000), (ids[1], 2_000), (ids[2], 13_000)]);
        assert!(matches!(
            record_for(project, ids[0], group(16_000, bad_member)).await,
            Err(ClaimError::Invalid(_))
        ));
        let report = worklist(&pg, firm, Some(&[project])).await.unwrap();
        assert_eq!(
            report.plans["ARAG"]
                .filing_review
                .eligible_unsubmitted_count,
            2
        );
        for _ in 0..2 {
            let claim = record_for(project, ids[0], group(6_000, allocations.clone()))
                .await
                .unwrap();
            assert_eq!(claim.state.claimed_cents, Some(6_000));
            assert_eq!(claim.state.grouped_allocations, allocations);
            assert_eq!(
                claim
                    .evidence
                    .iter()
                    .filter(|entry| matches!(entry.event.0, Event::GroupSubmission { .. }))
                    .count(),
                1
            );
        }
        assert!(matches!(
            record_for(project, ids[1], submit(2_000)).await,
            Err(ClaimError::Invalid(_))
        ));
        assert!(matches!(
            for_packet(&pg, project, firm, ids[1]).await,
            Err(ClaimError::Invalid("use the claim that includes this work"))
        ));
        let original = receipt::Receipt {
            provider_reference: "SAMPLE-GROUP".into(),
            filed_on: today,
            filed_cents: Some(6_000),
            message_id: None,
        };
        assert!(receipt::check(&pg, project, firm, ids[1], &original)
            .await
            .is_err());
        let asset = Uuid::new_v4();
        receipt::file(
            &pg,
            project,
            firm,
            actor,
            chrono_tz::UTC,
            ids[0],
            original.clone(),
            (asset, &"0".repeat(64)),
        )
        .await
        .unwrap();
        assert_eq!(
            receipt::existing(&pg, project, firm, ids[0], &original)
                .await
                .unwrap(),
            Some(asset)
        );
        record_for(
            project,
            ids[0],
            Event::Approval {
                reference: "SAMPLE-DECISION".into(),
                cents: 6_000,
            },
        )
        .await
        .unwrap();
        let paid = record_for(
            project,
            ids[0],
            Event::Payment {
                reference: "SAMPLE-PAYMENT".into(),
                cents: 6_000,
                remittance: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (paid.net_cents(), paid.state.outstanding()),
            (6_000, Some(0))
        );
        let shown: Vec<_> = exchanges(&pg, project, firm)
            .await
            .unwrap()
            .into_iter()
            .map(|row| (row.to_plan, row.what, row.cents, row.reference))
            .collect();
        let shown_row = |to_plan, what, reference: &str| {
            (to_plan, what, Some(6_000), Some(reference.to_owned()))
        };
        assert_eq!(
            shown,
            [
                shown_row(true, "Claim filed", "SAMPLE-GROUP"),
                shown_row(false, "Claim approved", "SAMPLE-DECISION"),
                shown_row(false, "Payment received", "SAMPLE-PAYMENT"),
            ]
        );
        let report = worklist(&pg, firm, Some(&[project])).await.unwrap();
        assert_eq!(
            report.plans["ARAG"]
                .filing_review
                .eligible_unsubmitted_count,
            0
        );
        assert_eq!(report.plans["ARAG"].submitted_unpaid_count, 0);
        assert!(report.plans["ARAG"].items.is_empty());
        let economics = serde_json::to_value(
            crate::practice_economics::read(&pg, firm, today, today)
                .await
                .unwrap(),
        )
        .unwrap();
        let claim = &economics["revenue"][0];
        assert_eq!(
            (
                claim["billed_cents"].as_i64(),
                claim["collected_cents"].as_i64()
            ),
            (Some(6_000), Some(6_000))
        );

        let other = crate::test_support::seed_project_on_firm(
            &crate::application_store::ApplicationStore::uninitialized(),
            Some(firm),
            "Synthetic Other Plan Case",
        )
        .await
        .id;
        sqlx::query(
            "UPDATE project SET legal_plan_id=$1, plan_case_number='SYNTHETIC-8' WHERE id=$2",
        )
        .bind(plan)
        .bind(other)
        .execute(pg.pool())
        .await
        .unwrap();
        let ungrouped = Uuid::new_v4();
        record_for(
            other,
            ungrouped,
            Event::WorkRecorded {
                work: fixed_fee_work(today),
            },
        )
        .await
        .unwrap();
        record_for(other, ungrouped, Event::Prepared).await.unwrap();
        assert!(matches!(
            record_for(other, ungrouped, submit(1_000)).await,
            Err(ClaimError::Duplicate)
        ));
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One plan case walks through each refusal to its accepted filing.
async fn a_group_is_refused_until_every_entry_is_prepared_eligible_and_from_one_plan_case() {
    crate::test_support::with_postgres(async {
        let (pg, firm, actor, project, plan) = plan_case("synthetic-group-refusals").await;
        let today = Utc::now().date_naive();
        let recorded = |change| record(&pg, project, firm, actor, chrono_tz::UTC, change);
        let [primary, member, unprepared, filed, foreign] = [(); 5].map(|()| Uuid::new_v4());
        let renumber = |number: &'static str| {
            sqlx::query("UPDATE project SET plan_case_number=$1 WHERE id=$2")
                .bind(number)
                .bind(project)
                .execute(pg.pool())
        };
        for claim in [primary, member, unprepared, filed, foreign] {
            if claim == foreign {
                renumber("SYNTHETIC-8").await.unwrap();
            }
            let work = fixed_fee_work(today);
            recorded(change(claim, today, Event::WorkRecorded { work }))
                .await
                .unwrap();
            if claim != unprepared {
                recorded(change(claim, today, Event::Prepared))
                    .await
                    .unwrap();
            }
        }
        renumber("SYNTHETIC-7").await.unwrap();
        let submission = Event::Submission {
            provider_reference: Some("SAMPLE-SINGLE".into()),
            sent_message_id: None,
            claimed_cents: Some(1_000),
        };
        recorded(change(filed, today, submission)).await.unwrap();

        let group = |reference: &str, from, with| {
            let event = Event::GroupSubmission {
                provider_reference: reference.into(),
                claimed_cents: 3_000,
                allocations: BTreeMap::from([(from, 1_000), (with, 2_000)]),
            };
            change(from, today, event)
        };
        let member_of = Event::GroupedInto { claim_id: primary };
        assert_eq!(
            refusal(&recorded(change(member, today, member_of)).await),
            "group the work from the claim that holds the provider reference"
        );
        let prepared = change(primary, today, Event::Prepared);
        assert_eq!(
            refusal(&group::record(&pg, project, firm, actor, chrono_tz::UTC, prepared).await),
            "expected a grouped submission"
        );
        let mut early = group("SAMPLE-GROUP", primary, member);
        early.occurred_on = today + Days::new(1);
        assert_eq!(
            refusal(&recorded(early).await),
            "event date is in the future"
        );
        for (reference, from, with, reason) in [
            (
                "synthetic-7",
                primary,
                member,
                "a claim reference must identify the filing, not the plan case",
            ),
            (
                "SAMPLE-GROUP",
                filed,
                member,
                "use a prepared primary claim or its existing filing before provider decision or payment",
            ),
            (
                "SAMPLE-GROUP",
                primary,
                foreign,
                "group work from one plan case",
            ),
            (
                "SAMPLE-GROUP",
                primary,
                unprepared,
                "each additional work entry must be prepared",
            ),
        ] {
            assert_eq!(
                refusal(&recorded(group(reference, from, with)).await),
                reason
            );
        }

        // The plan's filing milestone binds work that was prepared before it was configured.
        sqlx::query(
            "INSERT INTO legal_plan_filing_rule VALUES
             ($1,'SYNTHETIC','2020-01-01','matter_closed',10,'claims@example.com','Handling lawyer')",
        )
        .bind(plan)
        .execute(pg.pool())
        .await
        .unwrap();
        assert_eq!(
            refusal(&recorded(group("SAMPLE-GROUP", primary, member)).await),
            "each entry must be eligible on the verified filing date"
        );
        for claim in list(&pg, project, firm).await.unwrap() {
            assert!(claim.state.grouped_allocations.is_empty());
            assert_ne!(claim.stage(), Stage::Grouped);
        }

        sqlx::query("UPDATE project SET plan_closed_on=$1 WHERE id=$2")
            .bind(today)
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        let accepted = group("SAMPLE-GROUP", primary, member);
        let event_id = accepted.event_id;
        let claim = recorded(accepted).await.unwrap();
        assert_eq!(claim.stage(), Stage::Submitted);
        assert_eq!(claim.provider_reference().as_deref(), Some("SAMPLE-GROUP"));
        assert_eq!(claim.state.filing_due_on, Some(today + Days::new(10)));
        let docketed: Vec<(String, String)> = sqlx::query_as(
            "SELECT replay_key, status FROM project_deadlines WHERE project_id=$1 ORDER BY replay_key",
        )
        .bind(project)
        .fetch_all(pg.pool())
        .await
        .unwrap();
        let mut filings = [primary, member]
            .map(|claim| (format!("legal-plan-claim:{claim}"), "complete".to_owned()));
        filings.sort();
        assert_eq!(docketed, filings);

        // One filing is recorded once: neither its event id nor its claim takes another.
        let mut changed = group("SAMPLE-OTHER", primary, member);
        changed.event_id = event_id;
        for again in [changed, group("SAMPLE-OTHER", primary, member)] {
            assert!(matches!(recorded(again).await, Err(ClaimError::Duplicate)));
        }
        assert!(matches!(
            for_packet(&pg, project, firm, primary).await,
            Err(ClaimError::Invalid(
                "use the original provider evidence for a grouped filing"
            ))
        ));
        let db = crate::application_store::ApplicationStore::uninitialized();
        let row = crate::projects::find_by_id(&db, project)
            .await
            .unwrap()
            .unwrap();
        let mut connection = pg.pool().acquire().await.unwrap();
        let billed = for_matter_billing(&mut connection, &row, firm)
            .await
            .unwrap();
        let included = billed
            .iter()
            .find(|claim| claim.billing.id == member)
            .unwrap();
        assert_eq!(included.billing.status, "grouped");
        assert_eq!(included.billing.next_action, None);
        assert_eq!(included.filed_allocation_cents, Some(2_000));

        // The filing carries the money once: the included work is not listed beside it.
        let mut report = model::billing_report::BillingReport::default();
        let scope = crate::billing_report::ProjectScope {
            responsible: true,
            project_view: false,
            claims_firm: Some(firm),
        };
        crate::billing_report::add_project(&mut report, &pg, &row, actor, today, scope)
            .await
            .unwrap();
        let fees = report
            .verified_projected_fees
            .iter()
            .map(|fee| fee.basis.as_str())
            .collect::<Vec<_>>();
        let member = format!("Legal Plan Claim {member}");
        assert!(fees.contains(&format!("Legal Plan Claim {primary}").as_str()));
        assert!(!fees.contains(&member.as_str()));
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One claim is read through its list, packet, and review.
async fn a_recorded_claim_reads_back_as_a_packet_and_a_review_naming_what_is_missing() {
    crate::test_support::with_postgres(async {
        use crate::legal_plans::{set_claim_filing, ClaimFiling, ClaimProof, LegalPlanError};
        let (pg, firm, actor, project, plan_id) = plan_case("synthetic-packets").await;

        let mut filing = ClaimFiling {
            file_with: "claims@example.com".into(),
            subject: Some("Claim {case_number}".into()),
            invoice_to: None,
            form_title: Some("Synthetic claim form".into()),
            proof: vec![ClaimProof::EngagementLetter, ClaimProof::FiledDocument],
        };
        assert!(matches!(
            set_claim_filing(&pg, Uuid::new_v4(), plan_id, &filing).await,
            Err(LegalPlanError::NotFound)
        ));
        let saved = set_claim_filing(&pg, firm, plan_id, &filing).await.unwrap();
        assert_eq!(saved.claim_filing.as_ref(), Some(&filing));
        filing.proof.push(ClaimProof::FiledDocument);
        assert!(matches!(
            set_claim_filing(&pg, firm, plan_id, &filing).await,
            Err(LegalPlanError::Invalid("proof"))
        ));

        let today = Utc::now().date_naive();
        let work = fixed_fee_work(today);
        let claim_id = Uuid::new_v4();
        let change = |event_id, occurred_on, event| Change {
            claim_id,
            event_id,
            occurred_on,
            event,
        };
        let recorded = |change| record(&pg, project, firm, actor, chrono_tz::UTC, change);
        let predates = Event::WorkRecorded { work: work.clone() };
        assert!(matches!(
            recorded(change(Uuid::new_v4(), today - Days::new(1), predates)).await,
            Err(ClaimError::Invalid("work record predates service"))
        ));
        let opened = Uuid::new_v4();
        let work_event = Event::WorkRecorded { work: work.clone() };
        for _ in 0..2 {
            let claim = recorded(change(opened, today, work_event.clone()))
                .await
                .unwrap();
            assert_eq!((claim.id(), claim.stage()), (claim_id, Stage::Completed));
        }
        assert!(matches!(
            recorded(change(opened, today, Event::Prepared)).await,
            Err(ClaimError::Duplicate)
        ));

        let listed = list(&pg, project, firm).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].id(), listed[0].net_cents()), (claim_id, 0));
        assert_eq!(listed[0].provider_reference(), None);
        assert!(matches!(
            for_packet(&pg, project, firm, Uuid::new_v4()).await,
            Err(ClaimError::NotFound)
        ));

        let packet = crate::claim_packets::read(&pg, project, firm, claim_id)
            .await
            .unwrap();
        assert_eq!(packet.claim_stage, "completed");
        assert_eq!(packet.form_title, "Synthetic claim form");
        assert_eq!(packet.subject.as_deref(), Some("Claim SYNTHETIC-7"));
        assert_eq!(packet.file_with.as_deref(), Some("claims@example.com"));
        assert_eq!(packet.service, "Representation");
        assert_eq!(
            (packet.first_service_on, packet.last_service_on),
            (today, today)
        );
        assert_eq!(
            (packet.attorney_minutes, packet.total_cents),
            (Some(90), Some(12_000))
        );
        assert_eq!(
            (packet.covered_cents, packet.member_share_cents),
            (Some(12_000), Some(0))
        );
        assert_eq!(packet.lines.len(), 1);
        assert!(packet.proofs.is_empty());
        assert_eq!(
            packet.missing_proof,
            [ClaimProof::EngagementLetter, ClaimProof::FiledDocument]
        );

        let by_complaint = review::CaseStart {
            citation: None,
            by_complaint: true,
        };
        let reviewed = review::review(&pg, project, firm, claim_id, by_complaint)
            .await
            .unwrap();
        assert!(!reviewed.ready);
        assert_eq!(reviewed.verified_cents, Some(12_000));
        assert_eq!(reviewed.time.source, "attested");
        assert_eq!(reviewed.time.difference_minutes, Some(90));
        assert!(matches!(
            &reviewed.citation,
            review::Citation::NoneByComplaint { court_record } if court_record.case_number.is_none()
        ));
        for need in [
            "plan member ID",
            "court-stamped complaint",
            "verified court case number",
        ] {
            let named = reviewed
                .needs_evidence
                .iter()
                .any(|line| line.contains(need));
            assert!(named, "{need}");
        }
        let cited = review::CaseStart {
            citation: Some("SYNTHETIC-CITATION".into()),
            by_complaint: false,
        };
        let reviewed = review::review(&pg, project, firm, claim_id, cited)
            .await
            .unwrap();
        assert!(matches!(
            reviewed.citation,
            review::Citation::Cited { number } if number == "SYNTHETIC-CITATION"
        ));

        let packet_asset = Uuid::new_v4();
        let digest = "0".repeat(64);
        for _ in 0..2 {
            let filed = record_packet(
                &pg,
                project,
                firm,
                actor,
                claim_id,
                (packet_asset, &digest),
                chrono_tz::UTC,
            )
            .await
            .unwrap();
            assert_eq!(filed.stage(), Stage::Completed);
        }
        let stored: Option<String> = sqlx::query_scalar(
            "SELECT state->>'packet_asset_id' FROM legal_plan_claim WHERE id=$1",
        )
        .bind(claim_id)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        assert_eq!(stored, Some(packet_asset.to_string()));

        let refused = |occurred_on, event, reason: &'static str| {
            let attempt = recorded(change(Uuid::new_v4(), occurred_on, event));
            async move {
                let refused =
                    matches!(attempt.await, Err(ClaimError::Invalid(message)) if message == reason);
                assert!(refused, "{reason}");
            }
        };
        let reworked = |minutes, entries: &[Uuid]| {
            let mut work = fixed_fee_work(today);
            work.attorney_minutes = minutes;
            work.time_entry_ids = entries.to_vec();
            Event::WorkRecorded { work }
        };
        let unknown_entry = [Uuid::new_v4()];
        refused(
            today,
            reworked(Some(90), &unknown_entry),
            "supply Time Entry IDs or attested minutes",
        )
        .await;
        refused(
            today,
            reworked(None, &unknown_entry),
            "Time Entries must be distinct, unused, and on this Project",
        )
        .await;
        refused(
            today - Days::new(1),
            reworked(Some(60), &[]),
            "work record predates service",
        )
        .await;
        let case_number_as_reference = Event::Submission {
            provider_reference: Some("synthetic-7".into()),
            sent_message_id: None,
            claimed_cents: None,
        };
        refused(
            today,
            case_number_as_reference,
            "a claim reference must identify the filing, not the plan case",
        )
        .await;
        let interim = Event::PreparedWithInterimAuthorization {
            authorization_reference: "sample-interim".into(),
        };
        refused(
            today,
            interim,
            "interim authorization applies only to a claim still accruing covered hours",
        )
        .await;

        // A claim with no verified fee terms is not prepared, and the review counts it as prior work.
        let mut unpriced = claim(Service::AragRepresentation, None);
        unpriced.performed_on = today;
        unpriced.benefit = "SYNTHETIC-B".into();
        let second = Change {
            claim_id: Uuid::new_v4(),
            event_id: Uuid::new_v4(),
            occurred_on: today,
            event: Event::WorkRecorded { work: unpriced },
        };
        let second_id = second.claim_id;
        record(&pg, project, firm, actor, chrono_tz::UTC, second)
            .await
            .unwrap();
        let prepare = Change {
            claim_id: second_id,
            event_id: Uuid::new_v4(),
            occurred_on: today,
            event: Event::Prepared,
        };
        assert!(matches!(
            record(&pg, project, firm, actor, chrono_tz::UTC, prepare).await,
            Err(ClaimError::Invalid(
                "verify the claim's fee and filing terms before preparing"
            ))
        ));
        let packet = crate::claim_packets::read(&pg, project, firm, second_id)
            .await
            .unwrap();
        assert_eq!((packet.total_cents, packet.member_share_cents), (None, None));

        // A benefit filed on completed service does not wait for the covered hours.
        sqlx::query(
            "INSERT INTO legal_plan_filing_rule
             (legal_plan_id,benefit_code,effective_on,trigger,filing_destination,filer)
             VALUES ($1,'SYNTHETIC-C','2026-01-01','service_completed','claims@example.com','Handling lawyer')",
        )
        .bind(plan_id)
        .execute(pg.pool())
        .await
        .unwrap();
        let capped = Authorization::CappedHours {
            reference: "sample-authorization".into(),
            rate_cents_per_hour: 6_000,
            covered_minutes: 600,
            pending_minutes: 0,
        };
        let mut hourly = claim(Service::AragRepresentation, Some(capped));
        hourly.performed_on = today;
        hourly.benefit = "SYNTHETIC-C".into();
        let third_id = Uuid::new_v4();
        for event in [Event::WorkRecorded { work: hourly }, Event::Prepared] {
            let change = Change {
                claim_id: third_id,
                event_id: Uuid::new_v4(),
                occurred_on: today,
                event,
            };
            record(&pg, project, firm, actor, chrono_tz::UTC, change)
                .await
                .unwrap();
        }
        let packet = crate::claim_packets::read(&pg, project, firm, third_id)
            .await
            .unwrap();
        assert_eq!(packet.claim_stage, "prepared");
        let not_stated = review::CaseStart::default();
        let reviewed = review::review(&pg, project, firm, claim_id, not_stated)
            .await
            .unwrap();
        assert!(matches!(reviewed.citation, review::Citation::NotStated));
        let mut prior: Vec<_> = reviewed
            .prior_claims
            .iter()
            .map(|claim| (claim.id, claim.duplicate))
            .collect();
        prior.sort_unstable();
        let mut others = [(second_id, false), (third_id, false)];
        others.sort_unstable();
        assert_eq!(prior, others);
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One claim is walked from its receipt to its matched payments.
async fn a_filed_receipt_submits_the_claim_and_a_remittance_matches_its_payments() {
    crate::test_support::with_postgres(async {
        use receipt::Receipt;
        use remittance::{Action, Deposit, Line, Remittance};
        let (pg, firm, actor, project, _) = plan_case("synthetic-remittance").await;
        let today = Utc::now().date_naive();
        let claim_id = Uuid::new_v4();
        let recorded = |event| {
            let change = Change {
                claim_id,
                event_id: Uuid::new_v4(),
                occurred_on: today,
                event,
            };
            record(&pg, project, firm, actor, chrono_tz::UTC, change)
        };
        let work = fixed_fee_work(today);
        recorded(Event::WorkRecorded { work }).await.unwrap();

        let confirmation = |reference: &str, filed_on| Receipt {
            provider_reference: reference.into(),
            filed_on,
            filed_cents: None,
            message_id: Some("<receipt@example.com>".into()),
        };
        let unread = confirmation(" ", today);
        assert!(matches!(
            receipt::check(&pg, project, firm, claim_id, &unread).await,
            Err(ClaimError::Invalid(
                "enter the provider reference shown on the confirmation"
            ))
        ));
        assert!(matches!(
            receipt::check(&pg, project, firm, Uuid::new_v4(), &unread).await,
            Err(ClaimError::NotFound)
        ));
        let read = confirmation("SYN-CLAIM-1", today);
        receipt::check(&pg, project, firm, claim_id, &read)
            .await
            .unwrap();
        assert_eq!(
            receipt::existing(&pg, project, firm, claim_id, &read)
                .await
                .unwrap(),
            None
        );

        let receipt_asset = Uuid::new_v4();
        let digest = "0".repeat(64);
        let filed = receipt::file(
            &pg,
            project,
            firm,
            actor,
            chrono_tz::UTC,
            claim_id,
            read.clone(),
            (receipt_asset, &digest),
        )
        .await
        .unwrap();
        assert_eq!(
            (filed.claim.stage(), filed.reused),
            (Stage::Submitted, false)
        );
        assert_eq!(
            filed.claim.provider_reference().as_deref(),
            Some("SYN-CLAIM-1")
        );
        assert_eq!(
            receipt::existing(&pg, project, firm, claim_id, &read)
                .await
                .unwrap(),
            Some(receipt_asset)
        );
        let again = receipt::file(
            &pg,
            project,
            firm,
            actor,
            chrono_tz::UTC,
            claim_id,
            read.clone(),
            (receipt_asset, &digest),
        )
        .await
        .unwrap();
        assert_eq!(again.claim.stage(), Stage::Submitted);
        let other = confirmation("SYN-CLAIM-2", today);
        assert!(matches!(
            receipt::file(
                &pg,
                project,
                firm,
                actor,
                chrono_tz::UTC,
                claim_id,
                other,
                (receipt_asset, &digest)
            )
            .await,
            Err(ClaimError::Invalid(
                "the confirmation's provider reference does not match the claim's"
            ))
        ));
        let read_back = receipt::read_back(&pg, project, firm, claim_id, receipt_asset)
            .await
            .unwrap();
        assert!(read_back.reused);
        assert!(matches!(
            receipt::read_back(&pg, project, firm, Uuid::new_v4(), receipt_asset).await,
            Err(ClaimError::NotFound)
        ));

        recorded(Event::Approval {
            reference: "sample-approval".into(),
            cents: 12_000,
        })
        .await
        .unwrap();
        let notice = |number: &str, lines: Vec<(&str, i32)>, deposit_cents| Remittance {
            payment_number: number.into(),
            paid_on: today,
            total_cents: lines.iter().map(|(_, cents)| i64::from(*cents)).sum(),
            notice_message_id: Some(" <notice@example.com> ".into()),
            lines: lines
                .into_iter()
                .map(|(reference, cents)| Line {
                    claim_reference: reference.into(),
                    cents,
                })
                .collect(),
            deposit: Deposit {
                cents: deposit_cents,
                deposited_on: today,
            },
        };
        let explanation = Uuid::new_v4();
        let short_deposit = notice("PAY-1", vec![(" syn-claim-1 ", 10_000)], 9_000);
        let mut unconfirmed = remittance::plan(&pg, firm, &[project], &short_deposit)
            .await
            .unwrap();
        assert_eq!(
            unconfirmed.deposit_problems,
            ["the deposit amount does not match the payment total"]
        );
        assert!(matches!(
            remittance::write(
                &pg,
                firm,
                actor,
                chrono_tz::UTC,
                project,
                explanation,
                &mut unconfirmed
            )
            .await,
            Err(ClaimError::Invalid(
                "the deposit does not confirm this payment"
            ))
        ));

        let paid = notice(
            "PAY-1",
            vec![(" syn-claim-1 ", 10_000), ("SYN-UNKNOWN", 2_000)],
            12_000,
        );
        let mut matching = remittance::plan(&pg, firm, &[project], &paid)
            .await
            .unwrap();
        assert_eq!(
            matching.notice_message_id.as_deref(),
            Some("<notice@example.com>")
        );
        assert_eq!(matching.lines[0].action, Action::RecordPayment);
        assert_eq!(matching.lines[0].outstanding_cents, Some(12_000));
        assert_eq!(matching.lines[0].short_by_cents, Some(2_000));
        assert_eq!(matching.projects(), [project]);
        assert_eq!(matching.projects_to_write(), [project]);
        let held = [matching.clone()];
        let for_review = remittance::review(&held);
        assert_eq!(for_review.len(), 1);
        assert_eq!(for_review[0].claim_reference, "SYN-UNKNOWN");
        assert_eq!(for_review[0].reason, "no claim carries this claim number");
        remittance::write(
            &pg,
            firm,
            actor,
            chrono_tz::UTC,
            project,
            explanation,
            &mut matching,
        )
        .await
        .unwrap();
        assert_eq!(
            matching
                .lines
                .iter()
                .map(|line| line.written)
                .collect::<Vec<_>>(),
            [true, false]
        );
        let again = remittance::plan(&pg, firm, &[project], &paid)
            .await
            .unwrap();
        assert_eq!(again.lines[0].action, Action::AlreadyRecorded);
        assert!(again.projects_to_write().is_empty());

        // A payment entered by hand takes the provider's payment number instead of a second payment.
        recorded(Event::Payment {
            reference: "check 1001".into(),
            cents: 2_000,
            remittance: None,
        })
        .await
        .unwrap();
        let second = notice("PAY-2", vec![("SYN-CLAIM-1", 2_000)], 2_000);
        let mut referenced = remittance::plan(&pg, firm, &[project], &second)
            .await
            .unwrap();
        let by_hand = Action::AddReference {
            payment_reference: "check 1001".into(),
        };
        assert_eq!(referenced.lines[0].action, by_hand);
        remittance::write(
            &pg,
            firm,
            actor,
            chrono_tz::UTC,
            project,
            explanation,
            &mut referenced,
        )
        .await
        .unwrap();
        assert!(referenced.lines[0].written);
        let linked = remittance::plan(&pg, firm, &[project], &second)
            .await
            .unwrap();
        assert_eq!(linked.lines[0].action, Action::AlreadyRecorded);
        let claims = list(&pg, project, firm).await.unwrap();
        assert_eq!(claims[0].net_cents(), 12_000);
    })
    .await;
}

fn change(claim_id: Uuid, occurred_on: NaiveDate, event: Event) -> Change {
    Change {
        claim_id,
        event_id: Uuid::new_v4(),
        occurred_on,
        event,
    }
}

fn refusal(result: &Result<Claim, ClaimError>) -> &'static str {
    match result {
        Err(ClaimError::Invalid(reason)) => reason,
        _ => "not refused",
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Two claims are walked past their plan's one milestone.
async fn a_claim_waits_for_its_milestone_then_keeps_its_docketed_identity_and_window() {
    crate::test_support::with_postgres(async {
        let (pg, firm, actor, project, plan_id) = plan_case("synthetic-milestones").await;
        sqlx::query(
            "INSERT INTO legal_plan_filing_rule VALUES
             ($1,'SYNTHETIC','2020-01-01','matter_closed',10,'claims@example.com','Handling lawyer')",
        )
        .bind(plan_id)
        .execute(pg.pool())
        .await
        .unwrap();
        let today = Utc::now().date_naive();
        let long_ago = today - Days::new(30);
        let (current, late) = (Uuid::new_v4(), Uuid::new_v4());
        let recorded = |change| record(&pg, project, firm, actor, chrono_tz::UTC, change);
        for (claim, on) in [(current, today), (late, long_ago)] {
            let work = fixed_fee_work(on);
            recorded(change(claim, on, Event::WorkRecorded { work }))
                .await
                .unwrap();
        }
        assert_eq!(
            refusal(&recorded(change(current, today, Event::Prepared)).await),
            "the configured claim filing milestone has not occurred"
        );
        let next_actions = || async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let project = crate::projects::find_by_id(&db, project).await.unwrap().unwrap();
            let mut connection = pg.pool().acquire().await.unwrap();
            let claims = for_matter_billing(&mut connection, &project, firm);
            let mut next = std::collections::BTreeMap::new();
            for claim in claims.await.unwrap() {
                let filing = claim.billing.filing.unwrap();
                next.insert(filing.due_on, claim.billing.next_action.unwrap());
            }
            next
        };
        assert_eq!(
            next_actions().await.into_iter().collect::<Vec<_>>(),
            [(None, "Wait for the configured filing milestone".to_owned())]
        );

        sqlx::query("UPDATE project SET plan_closed_on=$1 WHERE id=$2")
            .bind(long_ago)
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        let next = next_actions().await;
        assert_eq!(
            next.keys().copied().collect::<Vec<_>>(),
            [Some(long_ago + Days::new(10)), Some(today + Days::new(10))]
        );
        assert_eq!(
            next[&Some(long_ago + Days::new(10))],
            "Review the expired filing window"
        );
        assert_eq!(
            refusal(&recorded(change(late, today, Event::Prepared)).await),
            "the configured claim filing window has elapsed"
        );

        // Recording the work again dockets the claim; from then its identity is fixed.
        let mut work = fixed_fee_work(today);
        recorded(change(current, today, Event::WorkRecorded { work: work.clone() }))
            .await
            .unwrap();
        work.benefit = "SYNTHETIC-B".into();
        assert_eq!(
            refusal(&recorded(change(current, today, Event::WorkRecorded { work })).await),
            "the docketed claim's benefit and service date are fixed"
        );
        let stored: String = sqlx::query_scalar(
            "SELECT state->'work'->>'benefit' FROM legal_plan_claim WHERE id=$1",
        )
        .bind(current)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        assert_eq!(stored, "SYNTHETIC");
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One filed claim is corrected, answered, decided, and matched.
async fn a_filed_claim_keeps_one_reference_and_its_packet_names_the_decision() {
    crate::test_support::with_postgres(async {
        use receipt::Receipt;
        use remittance::{Action, Deposit, Line, Remittance};
        let (pg, firm, actor, project, _) = plan_case("synthetic-decisions").await;
        let today = Utc::now().date_naive();
        let recorded = |change| record(&pg, project, firm, actor, chrono_tz::UTC, change);
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        for claim in [first, second] {
            let work = fixed_fee_work(today);
            recorded(change(claim, today, Event::WorkRecorded { work }))
                .await
                .unwrap();
        }
        let sent = |reference: Option<&str>| Event::Submission {
            provider_reference: reference.map(str::to_owned),
            sent_message_id: Some("<sent@example.com>".into()),
            claimed_cents: None,
        };
        recorded(change(first, today, sent(Some("SYN-1"))))
            .await
            .unwrap();
        // A correction under the claim's own reference reserves it once.
        let correction = Event::Correction {
            provider_reference: "syn-1".into(),
            claimed_cents: None,
        };
        let corrected = recorded(change(first, today, correction)).await.unwrap();
        assert_eq!(corrected.stage(), Stage::Submitted);
        let reserved = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM legal_plan_claim_event WHERE reference='syn-1'",
            )
            .fetch_one(pg.pool())
            .await
            .unwrap()
        };
        assert_eq!(reserved().await, 1);

        // The provider's later confirmation supplies the reference the filing lacked.
        recorded(change(second, today, sent(None))).await.unwrap();
        let confirmation = |reference: &str| Receipt {
            provider_reference: reference.into(),
            filed_on: today,
            filed_cents: None,
            message_id: Some("<receipt@example.com>".into()),
        };
        let asset = Uuid::new_v4();
        let digest = "0".repeat(64);
        let filed = receipt::file(
            &pg,
            project,
            firm,
            actor,
            chrono_tz::UTC,
            second,
            confirmation("SYN-2"),
            (asset, &digest),
        )
        .await
        .unwrap();
        assert_eq!(filed.claim.provider_reference().as_deref(), Some("SYN-2"));
        // The same confirmation message finds that receipt whatever reference was read from it.
        let misread = confirmation("SYN-Z");
        let found = receipt::existing(&pg, project, firm, second, &misread).await;
        assert_eq!(found.unwrap(), Some(asset));

        let stage = || async { for_packet(&pg, project, firm, first).await.unwrap().stage };
        assert_eq!(stage().await, "submitted");
        let approval = Event::Approval {
            reference: "sample-approval".into(),
            cents: 12_000,
        };
        recorded(change(first, today, approval)).await.unwrap();
        assert_eq!(stage().await, "approved");
        let denial = Event::Denial {
            reference: "sample-denial".into(),
        };
        recorded(change(first, today, denial)).await.unwrap();
        assert_eq!(stage().await, "denied");

        // An actor who is no Person cannot write evidence, and the claim keeps its state.
        let forged = change(second, today, Event::Denial { reference: "sample".into() });
        assert!(matches!(
            record(&pg, project, firm, Uuid::new_v4(), chrono_tz::UTC, forged).await,
            Err(ClaimError::Database(_))
        ));
        let claims = list(&pg, project, firm).await.unwrap();
        let kept = claims.iter().find(|claim| claim.id() == second).unwrap();
        assert_eq!(kept.stage(), Stage::Submitted);

        // Two plans may issue one number; the payment is then left for the lawyer.
        let notice = Remittance {
            payment_number: "PAY-1".into(),
            paid_on: today,
            total_cents: 12_000,
            notice_message_id: None,
            lines: vec![Line {
                claim_reference: "SYN-2".into(),
                cents: 12_000,
            }],
            deposit: Deposit {
                cents: 12_000,
                deposited_on: today,
            },
        };
        let mut matching = remittance::plan(&pg, firm, &[project], &notice).await.unwrap();
        assert_eq!(matching.lines[0].action, Action::RecordPayment);
        for _ in 0..2 {
            remittance::write(&pg, firm, actor, chrono_tz::UTC, project, asset, &mut matching)
                .await
                .unwrap();
            matching = remittance::plan(&pg, firm, &[project], &notice).await.unwrap();
            assert_eq!(matching.lines[0].action, Action::AlreadyRecorded);
            assert!(!matching.lines[0].written);
        }
        sqlx::query(
            "UPDATE legal_plan_claim SET state=state || '{\"provider_reference\":\"SYN-2\"}' WHERE id=$1",
        )
        .bind(first)
        .execute(pg.pool())
        .await
        .unwrap();
        let ambiguous = remittance::plan(&pg, firm, &[project], &notice).await.unwrap();
        assert!(ambiguous.projects_to_write().is_empty());
        let held = [ambiguous];
        assert_eq!(
            remittance::review(&held)[0].reason,
            "more than one claim carries this claim number"
        );
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Two itemized claims are filed, cited, and reviewed.
async fn a_review_of_itemized_work_cites_the_court_record_and_the_stamped_filing() {
    crate::test_support::with_postgres(async {
        use crate::legal_plans::{set_claim_filing, ClaimFiling, ClaimProof};
        let (pg, firm, actor, project, plan_id) = plan_case("synthetic-itemized").await;
        let filing = ClaimFiling {
            file_with: "claims@example.com".into(),
            subject: None,
            invoice_to: None,
            form_title: None,
            proof: vec![ClaimProof::FiledDocument],
        };
        set_claim_filing(&pg, firm, plan_id, &filing).await.unwrap();
        sqlx::query(
            "INSERT INTO person_project_role (person_id,project_id,participation)
             VALUES ($1,$2,'lawyer') ON CONFLICT DO NOTHING",
        )
        .bind(actor)
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
        let today = Utc::now().date_naive();
        let mut claims = Vec::new();
        for minutes in [40, 50] {
            let mut tx = pg.pool().begin().await.unwrap();
            sqlx::query(
                "SELECT set_config('navigator.time_entry_actor',$1,true),
                        set_config('navigator.time_entry_event_kind','created',true)",
            )
            .bind(actor.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
            let entry: Uuid = sqlx::query_scalar(
                "INSERT INTO time_entry (id,project_id,attorney_id,performed_on,minutes,description,
                 billable,rate_cents_per_hour,source,billing_status,inserted_at,updated_at)
                 VALUES (gen_random_uuid(),$1,$2,$3,$4,'Synthetic work',true,0,'manual','unbilled',now(),now())
                 RETURNING id",
            )
            .bind(project)
            .bind(actor)
            .bind(today)
            .bind(minutes)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            let mut work = fixed_fee_work(today);
            work.attorney_minutes = None;
            work.time_entry_ids = vec![entry];
            let recorded = change(Uuid::new_v4(), today, Event::WorkRecorded { work });
            let claim = record(&pg, project, firm, actor, chrono_tz::UTC, recorded).await;
            claims.push(claim.unwrap().id());
        }
        let document = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO asset (id,project_id,storage_key,content_type,byte_size,sha256_hex,slug)
             VALUES ($1,$2,'synthetic/stamped','application/pdf',1,'synthetic','court/complaint.pdf')",
        )
        .bind(document)
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO efiling_transactions (case_number,conformed_document_id,court,efsp,id,
             inserted_at,needs_entered_order,note,project_id,status,transaction_id,updated_at)
             VALUES ('SYN-CASE-1',$1,'Sample Court','Sample EFSP',gen_random_uuid(),now(),false,'',$2,
             'accepted','SYN-FILING-1',now())",
        )
        .bind(document)
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO matter_caption (id,project_id,firm_id,court,case_number,judicial_officer,
             department,filed_on,parties,counsel,synced_at) VALUES (gen_random_uuid(),$1,$2,
             ARRAY['Sample Court','Sample County'],'SYN-CASE-1','','','','[]','{}',now())",
        )
        .bind(project)
        .bind(firm)
        .execute(pg.pool())
        .await
        .unwrap();
        let filed = Event::Submission {
            provider_reference: Some("SYN-1".into()),
            sent_message_id: None,
            claimed_cents: None,
        };
        let filed = change(claims[0], today, filed);
        record(&pg, project, firm, actor, chrono_tz::UTC, filed)
            .await
            .unwrap();

        let start = review::CaseStart {
            citation: None,
            by_complaint: true,
        };
        let reviewed = review::review(&pg, project, firm, claims[0], start)
            .await
            .unwrap();
        assert_eq!(reviewed.time.source, "time_entries");
        assert_eq!(
            (reviewed.time.itemized_minutes, reviewed.time.itemized_entries),
            (40, 1)
        );
        assert_eq!(reviewed.time.difference_minutes, None);
        let review::Citation::NoneByComplaint { court_record } = reviewed.citation else {
            panic!("the case began by complaint");
        };
        assert_eq!(court_record.case_number.as_deref(), Some("SYN-CASE-1"));
        assert_eq!(court_record.court.as_deref(), Some("Sample Court, Sample County"));
        assert_eq!(court_record.stamped_filing, Some(document));
        assert_eq!(
            reviewed.evidence_ready,
            ["court/complaint.pdf", "court/complaint.pdf"]
        );
        let submitted = "the claim is already Submitted; record a correction instead";
        assert!(reviewed.needs_evidence.iter().any(|need| need == submitted));
        assert!(!reviewed.ready);
    })
    .await;
}

#[tokio::test]
async fn a_closed_case_without_a_claim_is_counted_only_for_a_plan_that_pays_claims() {
    crate::test_support::with_postgres(async {
        let (pg, firm, _, project, plan_id) = plan_case("synthetic-closed").await;
        sqlx::query("UPDATE project SET plan_closed_on=CURRENT_DATE WHERE id=$1")
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        let counted = worklist(&pg, firm, None).await.unwrap();
        assert_eq!(counted.plans["ARAG"].closed_projects_without_claim_count, 1);
        let unnamed: &[String] = &counted.plans["ARAG"].closed_projects_without_claim;
        assert!(unnamed.is_empty());
        // A reader's own matters are named; the Firm total is only counted.
        let own = worklist(&pg, firm, Some(&[project])).await.unwrap();
        assert_eq!(own.plans["ARAG"].closed_projects_without_claim.len(), 1);
        sqlx::query("UPDATE legal_plan SET name='Synthetic Plan' WHERE id=$1")
            .bind(plan_id)
            .execute(pg.pool())
            .await
            .unwrap();
        let unpaid = worklist(&pg, firm, None).await.unwrap();
        assert!(unpaid.plans.is_empty());
    })
    .await;
}

#[tokio::test]
async fn every_refused_claim_statement_reaches_the_caller() {
    crate::test_support::with_postgres(async {
        let (pg, firm, actor, project, _) = plan_case("synthetic-refused-claims").await;
        let today = Utc::now().date_naive();
        crate::fault_sweep_tests::sweep(&pg, "claim and its documents", move |_, pg| async move {
            let claim = Uuid::new_v4();
            let recorded = |event| {
                record(
                    &pg,
                    project,
                    firm,
                    actor,
                    chrono_tz::UTC,
                    change(claim, today, event),
                )
            };
            let mut work = fixed_fee_work(today);
            // One filing per benefit keeps each run's claim its own.
            work.benefit = format!("SYNTHETIC-{}", &claim.simple().to_string()[20..]);
            for event in [Event::WorkRecorded { work }, Event::Prepared] {
                if recorded(event).await.is_err() {
                    return true;
                }
            }
            let packet = crate::claim_packets::read(&pg, project, firm, claim).await;
            if packet.is_err() {
                return true;
            }
            assert_eq!(packet.unwrap().claim_stage, "prepared");
            false
        })
        .await;
        crate::fault_sweep_tests::sweep(&pg, "claim lists", move |_, pg| async move {
            list(&pg, project, firm).await.is_err() || worklist(&pg, firm, None).await.is_err()
        })
        .await;
    })
    .await;
}

#[test]
fn every_exchange_names_its_direction_amount_and_reference() {
    let reference = || "SAMPLE-1".to_owned();
    let shown = [
        Event::Submission {
            provider_reference: None,
            sent_message_id: None,
            claimed_cents: None,
        },
        Event::Correction {
            provider_reference: reference(),
            claimed_cents: Some(5),
        },
        Event::Denial {
            reference: reference(),
        },
        Event::Reversal {
            reference: reference(),
            cents: 7,
        },
        Event::Prepared,
    ]
    .iter()
    .map(|event| {
        event
            .exchange()
            .map(|(to_plan, what, cents, reference)| (to_plan, what, cents, reference.is_some()))
    })
    .collect::<Vec<_>>();
    assert_eq!(
        shown,
        [
            Some((true, "Claim filed", None, false)),
            Some((true, "Corrected claim filed", Some(5), true)),
            Some((false, "Claim denied", None, true)),
            Some((false, "Payment reversed", Some(7), true)),
            None,
        ]
    );
}
