use super::*;

#[test]
fn a_payment_reference_names_its_project_by_id_or_code() {
    let id = Uuid::new_v4();
    assert_eq!(
        project_scope_from_reference(&format!("Matter {id}")),
        Some(ProjectScopeRef::Id(id))
    );
    assert_eq!(
        project_scope_from_reference(" Matter sample-estate "),
        Some(ProjectScopeRef::Code("sample-estate".into()))
    );
    for unscoped in ["", "Matter ", "Invoice sample-estate", "Matter not a code!"] {
        assert_eq!(project_scope_from_reference(unscoped), None, "{unscoped}");
    }
}

#[test]
fn only_an_open_invoice_has_a_balance_due() {
    let invoice = |status, paid| MatterInvoice {
        id: Uuid::nil(),
        project_id: Uuid::nil(),
        source: Source::Check,
        external_id: Some("1001".into()),
        reference: "Check 1001".into(),
        status,
        amount_cents: 10_000,
        amount_paid_cents: paid,
        carried_payment_cents: 0,
        clearing_cents: 0,
        replacement_state: None,
        currency: "USD".into(),
        issued_on: None,
        due_on: None,
        payer: None,
        memo: None,
        status_reason: None,
        client_visible: false,
        invoice_document_id: None,
        invoice_number: None,
        stripe_account_id: None,
        destination: None,
        inserted_at: Utc::now(),
        updated_at: Utc::now(),
    };
    assert_eq!(invoice(Status::Sent, 2_500).balance_due_cents(), 7_500);
    assert_eq!(invoice(Status::Draft, 2_500).balance_due_cents(), 7_500);
    assert_eq!(invoice(Status::Sent, 12_000).balance_due_cents(), 0);
    assert!(Status::Sent.is_open());
    assert!(!Status::Draft.is_open());
    for (status, label) in [
        (Status::Pending, "pending"),
        (Status::Draft, "draft"),
        (Status::Sent, "sent"),
        (Status::Paid, "paid"),
        (Status::Void, "void"),
        (Status::Uncollectible, "uncollectible"),
        (Status::Disputed, "disputed"),
    ] {
        assert_eq!(status.as_str(), label);
    }
    for (source, label) in [
        (Source::Stripe, "stripe"),
        (Source::InPerson, "in_person"),
        (Source::Check, "check"),
        (Source::Wire, "wire"),
        (Source::Other, "other"),
        (Source::Imported, "imported"),
    ] {
        assert_eq!(source.as_str(), label);
    }
    let mut replacement = invoice(Status::Sent, 0);
    replacement.amount_cents = 7_500;
    replacement.carried_payment_cents = 2_500;
    assert_eq!(replacement.reported_total_cents(), 10_000);
    assert_eq!(replacement.reported_paid_cents(), 2_500);
    assert_eq!(replacement.balance_due_cents(), 7_500);
    for closed in [
        Status::Paid,
        Status::Void,
        Status::Uncollectible,
        Status::Pending,
    ] {
        assert_eq!(invoice(closed, 0).balance_due_cents(), 0, "{closed:?}");
    }
}

#[test]
fn firm_report_uses_collectible_balance_per_invoice() {
    let invoice = |status, amount_paid_cents| FirmInvoice {
        project_id: Uuid::nil(),
        invoice_id: Uuid::new_v4(),
        status,
        amount_cents: 10_000,
        amount_paid_cents,
        issued_on: Utc::now().date_naive(),
        currency: "USD".into(),
        brand: "Synthetic".into(),
        lawyer_dris: vec![],
    };
    let mut totals = GroupTotals::new();
    accumulate(&mut totals, "Synthetic", &invoice(Status::Sent, 2_500));
    accumulate(&mut totals, "Synthetic", &invoice(Status::Uncollectible, 0));
    accumulate(&mut totals, "Synthetic", &invoice(Status::Paid, 12_000));
    let group = &totals_into_groups(totals)[0];
    assert_eq!(group.invoiced_cents, 30_000);
    assert_eq!(group.paid_cents, 14_500);
    assert_eq!(group.due_cents, 7_500);
}

#[tokio::test]
async fn draft_credit_reserves_only_unapplied_funds() {
    use crate::postgres::fixtures::{connect, fresh_schema};
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let matter = crate::firm_side::tests::matter(&pg).await;
    let invoice = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO matter_invoice (id, project_id, source, reference, status, amount_cents, currency)
         VALUES ($1, $2, 'check', 'Synthetic invoice', 'paid', 10000, 'USD')",
    )
    .bind(invoice)
    .bind(matter.project_id)
    .execute(pg.pool())
    .await
    .unwrap();
    let payment = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO matter_invoice_payment (id, invoice_id, amount_cents, received_on, source)
         VALUES ($1, $2, 11500, current_date, 'check')",
    )
    .bind(payment)
    .bind(invoice)
    .execute(pg.pool())
    .await
    .unwrap();

    let draft = |amount_cents: i64| {
        sqlx::query(
            "INSERT INTO matter_invoice (id, project_id, source, reference, status, amount_cents, currency, composition)
             VALUES ($1, $2, 'stripe', 'Synthetic draft', 'pending', 3500, 'USD', $3)",
        )
        .bind(Uuid::new_v4())
        .bind(matter.project_id)
        .bind(serde_json::json!({ "credit": { "payment_id": payment, "amount_cents": amount_cents } }))
        .execute(pg.pool())
    };

    // The two drafts contend for the same payment. Only one may reserve $10.
    let (first, second) = tokio::join!(draft(1_000), draft(1_000));
    assert_ne!(first.is_ok(), second.is_ok());
    let error = first.and(second).unwrap_err();
    assert!(matches!(
        draft_insert_error(error.into()),
        MatterInvoiceError::Invalid(_)
    ));
    draft(500).await.unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM matter_invoice_credit WHERE payment_id = $1")
            .bind(payment)
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert_eq!(count, 2);

    // A voided invoice can still be replaced at the same credited balance.
    sqlx::query(
        "UPDATE matter_invoice SET status = 'void', status_reason = 'Synthetic replacement',
            external_id = 'in_SyntheticCredited'
         WHERE id = (SELECT invoice_id FROM matter_invoice_credit
                     WHERE payment_id = $1 AND amount_cents = 1000)",
    )
    .bind(payment)
    .execute(pg.pool())
    .await
    .unwrap();
    assert!(matches!(
        draft_insert_error(draft(1_000).await.unwrap_err().into()),
        MatterInvoiceError::Invalid(_)
    ));

    // A credit line frozen by the older composer has no reserved evidence.
    let legacy = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO matter_invoice (id, project_id, source, reference, status, amount_cents,
                                     currency, external_id, composition)
         VALUES ($1, $2, 'stripe', 'Synthetic legacy draft', 'draft', 3500, 'USD', 'in_SyntheticLegacy', $3)",
    )
    .bind(legacy)
    .bind(matter.project_id)
    .bind(serde_json::json!({
        "line_items": [{"description": "Credit for prior payment — synthetic receipt", "unit_amount_cents": -500}]
    }))
    .execute(pg.pool())
    .await
    .unwrap();
    let refusal: Option<String> =
        sqlx::query_scalar("SELECT matter_invoice_credit_send_error($1, $2)")
            .bind(legacy)
            .bind(matter.project_id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert_eq!(refusal.as_deref(), Some("unsupported_legacy_credit"));
}

#[tokio::test]
async fn replacing_an_invoice_preserves_receipts_and_requires_current_approval() {
    use crate::postgres::fixtures::{connect, fresh_schema};
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let matter = crate::firm_side::tests::matter(&pg).await;
    let original = Uuid::new_v4();
    let replacement = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO matter_invoice (id, project_id, source, reference, status, amount_cents, currency)
         VALUES ($1, $2, 'check', 'Synthetic invoice', 'sent', 10000, 'USD')",
    )
    .bind(original)
    .bind(matter.project_id)
    .execute(pg.pool())
    .await
    .unwrap();
    let pay = |cents| {
        sqlx::query(
            "INSERT INTO matter_invoice_payment (id, invoice_id, amount_cents, received_on, source)
             VALUES ($1, $2, $3, current_date, 'check')",
        )
        .bind(Uuid::new_v4())
        .bind(original)
        .bind(cents)
        .execute(pg.pool())
    };
    pay(2_500_i64).await.unwrap();
    sqlx::query(
        "INSERT INTO matter_invoice (id, project_id, source, reference, status, amount_cents, currency, composition)
         VALUES ($1, $2, 'stripe', 'Synthetic replacement', 'pending', 7500, 'USD', $3)",
    )
    .bind(replacement)
    .bind(matter.project_id)
    .bind(serde_json::json!({ "replaces_invoice_id": original, "carried_cents": 2500 }))
    .execute(pg.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE matter_invoice SET status='draft', external_id='in_test' WHERE id=$1")
        .bind(replacement)
        .execute(pg.pool())
        .await
        .unwrap();
    assert!(
        sqlx::query("UPDATE matter_invoice SET status='sent' WHERE id=$1")
            .bind(replacement)
            .execute(pg.pool())
            .await
            .is_err()
    );
    let approve = |confirmed| {
        sqlx::query_scalar::<_, bool>("SELECT approve_matter_invoice_replacement($1,$2,$3,$4)")
            .bind(matter.project_id)
            .bind(replacement)
            .bind(matter.lawyer)
            .bind(confirmed)
            .fetch_one(pg.pool())
    };
    assert!(approve(false).await.is_err());
    assert!(approve(true).await.unwrap());
    assert!(approve(true).await.unwrap());
    assert!(pay(100_i64).await.is_err());

    let (old_status, replacement_due, carried): (String, i64, i64) = sqlx::query_as(
        "SELECT old.status, new.amount_cents, p.amount_cents
         FROM matter_invoice_replacement r
         JOIN matter_invoice old ON old.id=r.original_invoice_id
         JOIN matter_invoice new ON new.id=r.replacement_invoice_id
         JOIN matter_invoice_payment p ON p.invoice_id=old.id
         WHERE old.id=$1",
    )
    .bind(original)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(
        (old_status.as_str(), replacement_due, carried),
        ("void", 7500, 2500)
    );
}

fn manual(source: Source, external_id: &str, status: Status, cents: i64) -> NewRecord {
    NewRecord {
        source,
        external_id: external_id.into(),
        amount_cents: cents,
        currency: "USD".into(),
        status,
        reference: Some("Synthetic invoice".into()),
        issued_on: Some(Utc::now().date_naive()),
        due_on: None,
        payer: None,
        memo: None,
        client_visible: false,
        receipt_document_id: None,
    }
}

fn refused(result: Result<MatterInvoice, MatterInvoiceError>) -> String {
    result
        .expect_err("the ledger refuses this record")
        .to_string()
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn an_empty_scope_and_a_bad_record_never_open_a_row() {
    let store = crate::application_store::ApplicationStore::uninitialized();
    assert!(for_projects(&store, &[]).await.unwrap().is_empty());
    assert_eq!(
        resolve_project_scope(&store, "Invoice synthetic")
            .await
            .unwrap(),
        None
    );
    let project = Uuid::nil();
    assert_eq!(
        refused(
            record(
                project,
                None,
                &manual(Source::Imported, "x", Status::Sent, 1)
            )
            .await
        ),
        "record the payment source for a new invoice"
    );
    assert_eq!(
        refused(
            record(
                project,
                None,
                &manual(Source::Check, "100", Status::Pending, 1)
            )
            .await
        ),
        "a recorded invoice is draft, sent, paid, void, or uncollectible"
    );
    assert_eq!(
        refused(
            record(
                project,
                None,
                &manual(Source::Check, "100", Status::Sent, -1)
            )
            .await
        ),
        "amount must be zero or more cents"
    );
    let mut currency = manual(Source::Check, "100", Status::Sent, 1);
    currency.currency = "usd".into();
    assert_eq!(
        refused(record(project, None, &currency).await),
        "currency must be an ISO code like USD"
    );
    assert_eq!(
        refused(record(project, None, &manual(Source::Check, " ", Status::Sent, 1)).await),
        "check the external id, reference, payer, and memo"
    );
    let mut memo = manual(Source::Check, "100", Status::Sent, 1);
    memo.memo = Some("line\nbreak".into());
    assert_eq!(
        refused(record(project, None, &memo).await),
        "check the external id, reference, payer, and memo"
    );
    assert_eq!(
        refused(
            record(
                project,
                None,
                &manual(Source::Stripe, "ch_1", Status::Sent, 1)
            )
            .await
        ),
        "a Stripe invoice's external id is its in_ id"
    );
    assert_eq!(
        record_verified_stripe(
            project,
            Uuid::nil(),
            &manual(Source::Check, "in_1", Status::Sent, 1),
            "acct_Synthetic"
        )
        .await
        .unwrap_err()
        .to_string(),
        "verified record requires Stripe"
    );
    let tomorrow = Utc::now().date_naive().succ_opt().unwrap();
    let mut future = NewPayment {
        amount_cents: 1,
        received_on: tomorrow,
        source: Source::Check,
        external_id: None,
        payer: None,
        memo: None,
        client_visible: false,
    };
    let payment_error = record_payment(project, Uuid::nil(), None, &future)
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(
        payment_error,
        "a payment is a positive amount received today or earlier, from its own source"
    );
    future.received_on = Utc::now().date_naive();
    future.amount_cents = 0;
    future.source = Source::Imported;
    assert_eq!(
        record_payment(project, Uuid::nil(), None, &future)
            .await
            .unwrap_err()
            .to_string(),
        payment_error
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines, clippy::large_futures)]
async fn stripe_identity_refresh_status_and_hand_payments_follow_the_ledger() {
    use crate::postgres::fixtures::{connect, fresh_schema};
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let matter = crate::firm_side::tests::matter(&pg).await;
    let project = matter.project_id;
    let today = Utc::now().date_naive();
    crate::postgres::accounting::with_test_db(pg.clone(), async move {
        let store = crate::application_store::ApplicationStore::uninitialized();
        let mut check = manual(Source::Check, "1001", Status::Draft, 10_000);
        check.reference = None;
        check.payer = Some(" Synthetic Client ".into());
        let drafted = record(project, Some(matter.lawyer), &check).await.unwrap();
        assert_eq!(drafted.reference, "Check 1001");
        assert_eq!(drafted.payer.as_deref(), Some("Synthetic Client"));
        let actor: Uuid = sqlx::query_scalar("SELECT created_by FROM matter_invoice WHERE id=$1")
            .bind(drafted.id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
        assert_eq!(actor, matter.lawyer);
        for (source, external, reference) in [
            (Source::Wire, "wire-1", "Wire wire-1"),
            (Source::InPerson, "cash-1", "Collected in person cash-1"),
            (Source::Other, "other-1", "Payment other-1"),
        ] {
            let mut input = manual(source, external, Status::Sent, 500);
            input.reference = None;
            assert_eq!(
                record(project, None, &input).await.unwrap().reference,
                reference
            );
        }
        let sent = set_status(project, drafted.id, Status::Sent, None)
            .await
            .unwrap();
        assert_eq!(sent.status, Status::Sent);
        assert!(sent.client_visible);
        let same = set_status(project, drafted.id, Status::Sent, None)
            .await
            .unwrap();
        assert_eq!(same.status_reason, None);
        assert_eq!(
            set_status(project, drafted.id, Status::Uncollectible, Some("  "))
                .await
                .unwrap_err()
                .to_string(),
            "voiding or marking an invoice uncollectible needs a reason"
        );
        let uncollectible = set_status(
            project,
            drafted.id,
            Status::Uncollectible,
            Some("Client closed"),
        )
        .await
        .unwrap();
        assert_eq!(
            uncollectible.status_reason.as_deref(),
            Some("Client closed")
        );
        assert!(
            set_status(project, drafted.id, Status::Void, Some("too late"))
                .await
                .is_err()
        );
        let paid = set_status(project, drafted.id, Status::Paid, None)
            .await
            .unwrap();
        assert_eq!(paid.status, Status::Paid);
        assert_eq!(
            set_status(project, Uuid::new_v4(), Status::Sent, None)
                .await
                .unwrap_err()
                .to_string(),
            "no such invoice on this Project"
        );

        let stripe = manual(Source::Stripe, "in_Hand", Status::Sent, 8_000);
        let verified = record_verified_stripe(project, matter.lawyer, &stripe, "acct_SyntheticA")
            .await
            .unwrap();
        assert_eq!(
            verified.stripe_account_id.as_deref(),
            Some("acct_SyntheticA")
        );
        assert_eq!(
            record_verified_stripe(project, matter.lawyer, &stripe, "acct_SyntheticA")
                .await
                .unwrap()
                .id,
            verified.id
        );
        assert!(matches!(
            record_verified_stripe(project, matter.lawyer, &stripe, "acct_SyntheticB").await,
            Err(MatterInvoiceError::Conflict("invoice"))
        ));
        assert_eq!(
            by_external(project, Source::Stripe, "in_Hand")
                .await
                .unwrap()
                .unwrap()
                .id,
            verified.id
        );
        assert_eq!(
            for_stripe_account("acct_SyntheticA", "in_Hand")
                .await
                .unwrap()
                .unwrap()
                .id,
            verified.id
        );
        assert!(for_stripe_account("acct_SyntheticA", "in_missing")
            .await
            .unwrap()
            .is_none());
        let other_project: Uuid = sqlx::query_scalar(
            "INSERT INTO project (id, code, name, status, entity_id, firm_id) \
             SELECT $1, code || '-b', name, status, entity_id, firm_id FROM project WHERE id=$2 \
             RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let duplicate_account =
            record_verified_stripe(other_project, matter.lawyer, &stripe, "acct_SyntheticA")
                .await
                .unwrap_err();
        assert!(
            duplicate_account
                .to_string()
                .contains("matter_invoice_stripe_identity"),
            "a repeated Stripe account is refused"
        );
        // Two rows under one provider identity name no single invoice.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE matter_invoice DROP CONSTRAINT IF EXISTS matter_invoice_stripe_identity; \
             DROP INDEX IF EXISTS matter_invoice_stripe_identity; \
             INSERT INTO matter_invoice SELECT (jsonb_populate_record(m, jsonb_build_object( \
               'id', gen_random_uuid(), 'project_id', '{other_project}'))).* \
             FROM matter_invoice m WHERE id='{}'",
            verified.id
        )))
        .execute(pg.pool())
        .await
        .unwrap();
        assert!(matches!(
            for_stripe_account("acct_SyntheticA", "in_Hand").await,
            Err(MatterInvoiceError::Conflict("Stripe invoice identity"))
        ));
        sqlx::query("DELETE FROM matter_invoice WHERE project_id=$1")
            .bind(other_project)
            .execute(pg.pool())
            .await
            .unwrap();

        let aged = manual(Source::Stripe, "in_Aged", Status::Paid, 100);
        let aged = record_verified_stripe(project, matter.lawyer, &aged, "acct_Aged")
            .await
            .unwrap();
        sqlx::query(
            "UPDATE matter_invoice SET updated_at = now() - interval '40 days' WHERE id=$1",
        )
        .bind(aged.id)
        .execute(pg.pool())
        .await
        .unwrap();
        let queued = stripe_refresh_queue().await.unwrap();
        assert!(queued.iter().any(|row| row.1 == verified.id));
        assert!(queued.iter().all(|row| row.1 != aged.id));

        let draft = manual(Source::Stripe, "in_DraftStatus", Status::Draft, 4_000);
        let draft = record(project, None, &draft).await.unwrap();
        reconcile_stripe_status(&draft, Status::Uncollectible, false, false)
            .await
            .unwrap();
        reconcile_stripe_status(&draft, Status::Sent, false, false)
            .await
            .unwrap();
        let still = find(project, draft.id).await.unwrap().unwrap();
        assert_eq!(still.status, Status::Uncollectible);
        reconcile_stripe_status(&still, Status::Paid, false, false)
            .await
            .unwrap();
        assert_eq!(
            find(project, draft.id).await.unwrap().unwrap().status,
            Status::Paid
        );
        let open = manual(Source::Stripe, "in_Open", Status::Sent, 2_000);
        let open = record(project, None, &open).await.unwrap();
        reconcile_stripe_status(&open, Status::Paid, false, false)
            .await
            .unwrap();
        assert_eq!(
            find(project, open.id).await.unwrap().unwrap().status,
            Status::Paid
        );

        let payable = manual(Source::Check, "2002", Status::Sent, 5_000);
        let payable = record(project, None, &payable).await.unwrap();
        let pay = |cents, external| NewPayment {
            amount_cents: cents,
            received_on: today,
            source: Source::Check,
            external_id: external,
            payer: Some(" Synthetic ".into()),
            memo: None,
            client_visible: false,
        };
        let (partial, payment) = record_payment(
            project,
            payable.id,
            Some(matter.lawyer),
            &pay(1_000, Some("dup".into())),
        )
        .await
        .unwrap();
        assert_eq!(payment.payer.as_deref(), Some("Synthetic"));
        assert_eq!(partial.balance_due_cents(), 4_000);
        assert!(matches!(
            record_payment(project, payable.id, None, &pay(2_000, Some("dup".into()))).await,
            Err(MatterInvoiceError::Conflict("payment"))
        ));
        let (anonymous, _) = record_payment(project, payable.id, None, &pay(500, None))
            .await
            .unwrap();
        assert_eq!(anonymous.amount_paid_cents, 1_500);
        assert_eq!(payments(payable.id).await.unwrap().len(), 2);
        assert!(payments(Uuid::new_v4()).await.unwrap().is_empty());
        let voided = set_status(project, payable.id, Status::Void, Some("Stopped"))
            .await
            .unwrap();
        assert_eq!(voided.balance_due_cents(), 0);
        assert_eq!(
            record_payment(project, payable.id, None, &pay(1, Some("later".into())))
                .await
                .unwrap_err()
                .to_string(),
            "a void or uncreated invoice takes no payment"
        );
        assert_eq!(
            record_payment(project, Uuid::new_v4(), None, &pay(1, None))
                .await
                .unwrap_err()
                .to_string(),
            "no such invoice on this Project"
        );
        assert!(find_for_allocation(&store, "Check 2002")
            .await
            .unwrap()
            .is_none());
        let mut named = manual(Source::Wire, "wire-unique", Status::Sent, 100);
        named.reference = Some("Unique wire reference".into());
        let named = record(project, None, &named).await.unwrap();
        assert_eq!(
            find_for_allocation(&store, "  Unique wire reference  ")
                .await
                .unwrap()
                .unwrap()
                .id,
            named.id
        );
        assert!(find_for_allocation(&store, "missing reference")
            .await
            .unwrap()
            .is_none());

        let zero = manual(Source::Stripe, "in_ZeroSend", Status::Draft, 0);
        let zero = record(project, None, &zero).await.unwrap();
        let hidden = confirm_stripe_send(project, zero.id, false).await.unwrap();
        assert_eq!(
            (hidden.status, hidden.client_visible),
            (Status::Paid, false)
        );
        let shown = manual(Source::Stripe, "in_Shown", Status::Draft, 100);
        let shown = record(project, None, &shown).await.unwrap();
        let shown = confirm_stripe_send(project, shown.id, true).await.unwrap();
        assert_eq!((shown.status, shown.client_visible), (Status::Sent, true));
        assert_eq!(
            confirm_stripe_send(project, named.id, true)
                .await
                .unwrap()
                .status,
            Status::Sent
        );
        assert_eq!(
            confirm_stripe_send(project, Uuid::new_v4(), true)
                .await
                .unwrap_err()
                .to_string(),
            "no such invoice on this Project"
        );
    })
    .await;
}

fn draft_plan(
    project: Uuid,
    person: Uuid,
    request: Uuid,
    cents: i64,
    composition: serde_json::Value,
) -> DraftPlan {
    let today = Utc::now().date_naive();
    DraftPlan {
        project_id: project,
        request_id: request,
        reference: " Synthetic draft ".into(),
        amount_cents: cents,
        currency: "USD".into(),
        issued_on: today,
        due_on: today,
        memo: Some(" Reviewed ".into()),
        composition,
        destination: "trust",
        trust_state: Some("NV".into()),
        stripe_account_id: "acct_SyntheticDraft".into(),
        destination_approval_id: None,
        billed_person_id: person,
        created_by: person,
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines, clippy::large_futures)]
async fn pending_drafts_carry_replacements_credits_and_the_firm_rollup() {
    use crate::postgres::fixtures::{connect, fresh_schema};
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    let matter = crate::firm_side::tests::matter(&pg).await;
    let project = matter.project_id;
    let (firm, code): (Uuid, String) =
        sqlx::query_as("SELECT firm_id, code FROM project WHERE id=$1")
            .bind(project)
            .fetch_one(pg.pool())
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO brand (name, brand_key, firm_id) VALUES ('Synthetic Ledger Brand', 'ledger-brand', $1), ('unknown-brand', 'unknown-brand', $1)",
    )
    .bind(firm)
    .execute(pg.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO firm_brand (firm_id, brand_key) VALUES ($1, 'ledger-brand'), ($1, 'unknown-brand')",
    )
    .bind(firm)
    .execute(pg.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE project SET brand='ledger-brand' WHERE id=$1")
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE person_project_role SET is_lawyer_dri=true WHERE person_id=$1 AND project_id=$2",
    )
    .bind(matter.lawyer)
    .bind(project)
    .execute(pg.pool())
    .await
    .unwrap();
    let lawyer_name: String = sqlx::query_scalar("SELECT name FROM person WHERE id=$1")
        .bind(matter.lawyer)
        .fetch_one(pg.pool())
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO project (id, code, name, status, entity_id, firm_id, brand) \
         SELECT $1, code || '-c', name, status, entity_id, firm_id, 'unknown-brand' FROM project WHERE id=$2 \
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    let admitted = crate::postgres::PostgresDb::with_application_db(pg.clone(), async move {
        crate::postgres::accounting::with_test_db(pg.clone(), async move {
            let store = crate::application_store::ApplicationStore::uninitialized();
            let today = Utc::now().date_naive();
            let request = Uuid::new_v4();
            let composition = serde_json::json!({"lines": ["Synthetic"]});
            let plan = draft_plan(project, matter.client, request, 3_500, composition.clone());
            let pending = insert_pending(&plan).await.unwrap();
            assert_eq!(pending.reference, "Synthetic draft");
            assert_eq!(pending.memo.as_deref(), Some("Reviewed"));
            assert_eq!(pending.status, Status::Pending);
            assert_eq!(
                record_payment(
                    project,
                    pending.id,
                    None,
                    &NewPayment {
                        amount_cents: 1,
                        received_on: today,
                        source: Source::Check,
                        external_id: None,
                        payer: None,
                        memo: None,
                        client_visible: false,
                    },
                )
                .await
                .unwrap_err()
                .to_string(),
                "a void or uncreated invoice takes no payment"
            );
            assert_eq!(insert_pending(&plan).await.unwrap().id, pending.id);
            let mut changed = plan.clone();
            changed.amount_cents = 1;
            assert!(matches!(
                insert_pending(&changed).await,
                Err(MatterInvoiceError::Conflict("request id"))
            ));
            assert_eq!(
                by_request(project, request).await.unwrap().unwrap().id,
                pending.id
            );
            check_draft_composition(project, pending.id, &composition)
                .await
                .unwrap();
            assert!(matches!(
                check_draft_composition(project, pending.id, &serde_json::json!({"lines": []})).await,
                Err(MatterInvoiceError::Conflict("request id"))
            ));
            assert_eq!(
                check_draft_composition(project, Uuid::new_v4(), &composition)
                    .await
                    .unwrap_err()
                    .to_string(),
                "no such invoice on this Project"
            );
            let (frozen, attempted_at) = super::composition(project, pending.id).await.unwrap();
            assert_eq!(frozen, composition);
            let attempted_at = attempted_at.unwrap();
            assert_eq!(
                super::composition(project, pending.id).await.unwrap().1,
                Some(attempted_at)
            );
            assert_eq!(
                attach_stripe(project, pending.id, "draft_1")
                    .await
                    .unwrap_err()
                    .to_string(),
                "a Stripe invoice id starts with in_"
            );
            let attached = attach_stripe(project, pending.id, "in_SyntheticDraft")
                .await
                .unwrap();
            assert_eq!(
                (attached.status, attached.external_id.as_deref()),
                (Status::Draft, Some("in_SyntheticDraft"))
            );
            assert_eq!(
                attach_stripe(project, pending.id, "in_SyntheticDraft")
                    .await
                    .unwrap()
                    .id,
                pending.id
            );
            assert!(matches!(
                attach_stripe(project, pending.id, "in_Other").await,
                Err(MatterInvoiceError::Conflict("Stripe invoice"))
            ));
            assert!(require_current_credit(project, pending.id).await.is_ok());
            assert!(!require_replacement_review(pending.id).await.unwrap());

            let original = record(project, None, &manual(Source::Check, "3003", Status::Sent, 10_000))
                .await
                .unwrap();
            record_payment(
                project,
                original.id,
                None,
                &NewPayment {
                    amount_cents: 2_500,
                    received_on: today,
                    source: Source::Check,
                    external_id: Some("3003-a".into()),
                    payer: None,
                    memo: None,
                    client_visible: false,
                },
            )
            .await
            .unwrap();
            let bad = draft_plan(
                project,
                matter.client,
                Uuid::new_v4(),
                7_000,
                serde_json::json!({"replaces_invoice_id": original.id, "carried_cents": 2500}),
            );
            assert_eq!(
                insert_pending(&bad).await.unwrap_err().to_string(),
                "Review the original invoice, payments, and collection status"
            );
            let replacement_request = Uuid::new_v4();
            let replacement = insert_pending(
                &draft_plan(
                    project,
                    matter.client,
                    replacement_request,
                    7_500,
                    serde_json::json!({"replaces_invoice_id": original.id, "carried_cents": 2500}),
                ),
            )
            .await
            .unwrap();
            assert_eq!(
                require_replacement_review(replacement.id)
                    .await
                    .unwrap_err()
                    .to_string(),
                "Review and approve the invoice replacement before sending"
            );
            let again = draft_plan(
                project,
                matter.client,
                Uuid::new_v4(),
                7_500,
                serde_json::json!({"replaces_invoice_id": original.id, "carried_cents": 2500}),
            );
            assert!(matches!(
                insert_pending(&again).await,
                Err(MatterInvoiceError::Conflict("invoice replacement"))
            ));
            attach_stripe(project, replacement.id, "in_Replacement")
                .await
                .unwrap();
            assert_eq!(
                approve_replacement(project, replacement.id, matter.lawyer, false)
                    .await
                    .unwrap_err()
                    .to_string(),
                "Review the original invoice, payments, and collection status"
            );
            assert_eq!(
                approve_replacement(project, Uuid::new_v4(), matter.lawyer, true)
                    .await
                    .unwrap_err()
                    .to_string(),
                "no such invoice on this Project"
            );
            let approved = approve_replacement(project, replacement.id, matter.lawyer, true)
                .await
                .unwrap();
            assert_eq!(approved.carried_payment_cents, 2_500);
            assert_eq!(approved.reported_total_cents(), 10_000);
            assert_eq!(approved.reported_paid_cents(), 2_500);
            assert!(approved.replacement_state.unwrap().approved);
            assert!(require_replacement_review(replacement.id).await.unwrap());
            assert_eq!(
                find(project, original.id).await.unwrap().unwrap().status,
                Status::Void
            );

            let legacy = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO matter_invoice (id, project_id, source, reference, status, amount_cents, currency, external_id, composition)
                 VALUES ($1,$2,'stripe','Synthetic legacy','draft',3500,'USD','in_Legacy',$3)",
            )
            .bind(legacy)
            .bind(project)
            .bind(serde_json::json!({"line_items": [{"description": "Credit for prior payment — synthetic", "unit_amount_cents": -500}]}))
            .execute(pg.pool())
            .await
            .unwrap();
            assert_eq!(
                require_current_credit(project, legacy).await.unwrap_err().to_string(),
                "Create a new draft with a recorded payment or cleared trust transfer for the credit"
            );
            let transfer = Uuid::new_v4();
            let uncleared = Uuid::new_v4();
            let mut journal = pg.pool().begin().await.unwrap();
            sqlx::query(
                "INSERT INTO journal_entry (id, firm_id, command_key, actor_id, occurred_at, memo, payload, digest)
                 VALUES ($1,$2,$3,$4,now(),'Synthetic','{\"links\":[]}','synthetic')",
            )
            .bind(transfer)
            .bind(firm)
            .bind(transfer.to_string())
            .bind(matter.lawyer)
            .execute(&mut *journal)
            .await
            .unwrap();
            for (position, quantity) in [(1_i32, "100"), (2, "-100")] {
                sqlx::query(
                    "INSERT INTO journal_posting (entry_id, firm_id, position, account, unit, quantity, category, ownership, restrictions)
                     VALUES ($1,$2,$3,'operating','{\"kind\":\"fiat\",\"currency\":\"USD\",\"decimals\":2}',$4::numeric,'operating','firm','[]')",
                )
                .bind(transfer)
                .bind(firm)
                .bind(position)
                .bind(quantity)
                .execute(&mut *journal)
                .await
                .unwrap();
            }
            journal.commit().await.unwrap();
            sqlx::query(
                "INSERT INTO matter_invoice (id, project_id, source, reference, status, amount_cents, currency, external_id)
                 VALUES ($1,$2,'stripe','Synthetic uncleared','draft',1000,'USD','in_Uncleared')",
            )
            .bind(uncleared)
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO matter_invoice_credit (invoice_id, transfer_entry_id, transfer_key, amount_cents)
                 VALUES ($1,$2,'synthetic-transfer',100)",
            )
            .bind(uncleared)
            .bind(transfer)
            .execute(pg.pool())
            .await
            .unwrap();
            assert_eq!(
                require_current_credit(project, uncleared)
                    .await
                    .unwrap_err()
                    .to_string(),
                "Review the cleared trust transfer before sending"
            );

            let operating_request = Uuid::new_v4();
            let mut operating = draft_plan(
                project,
                matter.client,
                operating_request,
                1_200,
                serde_json::json!({"lines": ["Operating"]}),
            );
            operating.trust_state = None;
            let operating_row = insert_pending_operating(&operating, firm, "Collect earned fees", "digest-1")
                .await
                .unwrap();
            assert_eq!(operating_row.destination.as_deref(), Some("operating"));
            assert_eq!(
                insert_pending_operating(&operating, firm, "Again", "digest-2")
                    .await
                    .unwrap()
                    .id,
                operating_row.id
            );
            let approvals: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM invoice_destination_approval WHERE project_id=$1",
            )
            .bind(project)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert_eq!(approvals, 1);
            operating.amount_cents = 5;
            assert!(matches!(
                insert_pending_operating(&operating, firm, "Changed", "digest-3").await,
                Err(MatterInvoiceError::Conflict("request id"))
            ));

            record(
                project,
                None,
                &manual(Source::Check, "issued-now", Status::Sent, 10_000),
            )
            .await
            .unwrap();
            let mut uncollectible = manual(Source::Check, "issued-dead", Status::Uncollectible, 2_000);
            uncollectible.reference = Some("Uncollectible".into());
            let uncollectible = record(project, None, &uncollectible).await.unwrap();
            assert_eq!(uncollectible.status, Status::Uncollectible);
            let mut euros = manual(Source::Wire, "euro-1", Status::Sent, 5_000);
            euros.currency = "EUR".into();
            let euros = record(other, None, &euros).await.unwrap();
            record_payment(
                other,
                euros.id,
                None,
                &NewPayment {
                    amount_cents: 5_000,
                    received_on: today,
                    source: Source::Wire,
                    external_id: Some("euro-pay".into()),
                    payer: None,
                    memo: None,
                    client_visible: false,
                },
            )
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO matter_invoice (id, project_id, source, external_id, reference, status, amount_cents, currency)
                 VALUES ($1,$2,'check','old','Old invoice','sent',9000,'USD')",
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
            sqlx::query("UPDATE matter_invoice SET issued_on = current_date - 40 WHERE external_id='old'")
                .execute(pg.pool())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO matter_invoice (id, project_id, source, external_id, reference, status, amount_cents, currency, issued_on)
                 VALUES ($1,$2,'check','draft-hidden','Hidden draft','draft',100,'USD',current_date)",
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();

            let issued = for_firm_since(&store, firm, today).await.unwrap();
            assert!(issued.iter().any(|row| row.currency == "EUR" && row.brand == "unknown-brand"));
            assert!(issued.iter().all(|row| row.invoice_id != pending.id));
            assert!(for_firm_since(&store, Uuid::new_v4(), today)
                .await
                .unwrap()
                .is_empty());
            let rollup = firm_thirty_day_rollup(&store, firm, Utc::now()).await.unwrap();
            let usd = rollup
                .currencies
                .iter()
                .find(|row| row.currency == "USD")
                .unwrap();
            assert_eq!(usd.total_invoiced_cents, 12_000);
            assert_eq!(usd.total_paid_cents, 0);
            assert!(usd
                .by_brand
                .iter()
                .any(|row| row.label == "Synthetic Ledger Brand" && row.due_cents > 0));
            assert!(usd
                .by_lawyer_dri
                .iter()
                .any(|row| row.label == lawyer_name));
            let eur = rollup
                .currencies
                .iter()
                .find(|row| row.currency == "EUR")
                .unwrap();
            assert_eq!(eur.by_brand[0].label, "unknown-brand");
            assert_eq!(eur.by_lawyer_dri[0].label, "Unassigned");
            assert_eq!(eur.total_paid_cents, 5_000);
            assert!(firm_thirty_day_rollup(&store, Uuid::new_v4(), Utc::now())
                .await
                .unwrap()
                .currencies
                .is_empty());
            assert_eq!(
                resolve_project_scope(&store, &format!("Matter {project}"))
                    .await
                    .unwrap(),
                Some(project)
            );
            assert_eq!(
                resolve_project_scope(&store, &format!("Matter {code}"))
                    .await
                    .unwrap(),
                Some(project)
            );
            assert_eq!(
                resolve_project_scope(&store, "Matter missing-matter")
                    .await
                    .unwrap(),
                None
            );
        })
        .await;
    })
    .await;
    admitted.unwrap();
}

#[tokio::test]
#[allow(clippy::large_futures, clippy::too_many_lines)]
async fn a_deleted_draft_returns_its_work_to_unbilled_and_a_sent_invoice_keeps_it() {
    use crate::postgres::fixtures::{connect, fresh_schema};
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let matter = crate::firm_side::tests::matter(&pg).await;
    let project = matter.project_id;
    let invoice = |status: &'static str, external: &'static str| {
        let pg = pg.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO matter_invoice (id, project_id, source, external_id, reference, status, amount_cents,
                   currency, created_by)
                 VALUES ($1, $2, 'stripe', $3, 'Synthetic draft', $4, 2700, 'USD', $5)",
            )
            .bind(id)
            .bind(project)
            .bind(external)
            .bind(status)
            .bind(matter.lawyer)
            .execute(pg.pool())
            .await
            .unwrap();
            id
        }
    };
    let draft = invoice("draft", "in_SyntheticDraft").await;
    let sent = invoice("sent", "in_SyntheticSent").await;
    // One hour of time and one expense drafted onto each invoice.
    let mut work = Vec::new();
    for on in [draft, sent] {
        let entry = Uuid::new_v4();
        let mut created = pg.pool().begin().await.unwrap();
        sqlx::query(
            "SELECT set_config('navigator.time_entry_actor',$1,true),
                    set_config('navigator.time_entry_event_kind','created',true)",
        )
        .bind(matter.lawyer.to_string())
        .execute(&mut *created)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO time_entry (id,project_id,attorney_id,performed_on,minutes,description,billable,
               rate_cents_per_hour,source,billing_status,matter_invoice_id,inserted_at,updated_at)
             VALUES ($1,$2,$3,current_date,60,'Drafted work',true,1500,'manual','invoiced',$4,now(),now())",
        )
        .bind(entry)
        .bind(project)
        .bind(matter.lawyer)
        .bind(on)
        .execute(&mut *created)
        .await
        .unwrap();
        created.commit().await.unwrap();
        let mut tx = pg.pool().begin().await.unwrap();
        sqlx::query(
            "SELECT set_config('navigator.project_cost_actor',$1,true),
                    set_config('navigator.project_cost_event_kind','created',true)",
        )
        .bind(matter.lawyer.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
        let receipt: Uuid = sqlx::query_scalar(
            "INSERT INTO asset (storage_key,content_type,byte_size,sha256_hex,project_id,kind)
             VALUES ($1,'application/pdf',100,repeat('a',64),$2,'receipt') RETURNING id",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(project)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let cost: Uuid = sqlx::query_scalar(
            "INSERT INTO project_costs (id,project_id,occurred_on,payee,description,amount_cents,currency,
               amount_status,billing_status,matter_invoice_id,receipt_document_id,source_reference,
               idempotency_payload,idempotency_key,inserted_at,updated_at)
             VALUES (gen_random_uuid(),$1,current_date,'Synthetic vendor','Copies',1200,'USD','confirmed','invoiced',
                     $2,$3,$4,'{}'::jsonb,$4,now(),now()) RETURNING id",
        )
        .bind(project)
        .bind(on)
        .bind(receipt)
        .bind(format!("receipt::{receipt}"))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        work.push((entry, cost));
    }
    let status = |entry: Uuid, cost: Uuid| {
        let pg = pg.clone();
        async move {
            let time: (String, Option<Uuid>) = sqlx::query_as(
                "SELECT billing_status, matter_invoice_id FROM time_entry WHERE id=$1",
            )
            .bind(entry)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let expense: (String, Option<Uuid>) = sqlx::query_as(
                "SELECT billing_status, matter_invoice_id FROM project_costs WHERE id=$1",
            )
            .bind(cost)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            (time, expense)
        }
    };
    let lawyer = matter.lawyer;
    let after = crate::postgres::accounting::with_test_db(pg.clone(), async move {
        // A sent invoice is never deleted, and its work stays invoiced.
        assert!(matches!(
            release_deleted_draft(project, sent, Some(lawyer), "Never sent").await,
            Err(MatterInvoiceError::Invalid(_))
        ));
        assert!(matches!(
            release_deleted_draft(project, draft, Some(lawyer), " ").await,
            Err(MatterInvoiceError::Invalid(_))
        ));
        // With no lawyer named (deleted in Stripe), the drafting lawyer is recorded.
        let closed =
            release_deleted_draft(project, draft, None, "Draft deleted in Stripe; never sent")
                .await
                .unwrap();
        // Closing it again changes nothing.
        let again = release_deleted_draft(project, draft, Some(lawyer), "Again")
            .await
            .unwrap();
        (closed, again)
    })
    .await;
    let (closed, again) = after;
    assert_eq!(closed.status, Status::Void);
    assert_eq!(
        closed.status_reason.as_deref(),
        Some("Draft deleted in Stripe; never sent")
    );
    assert!(!closed.client_visible);
    assert_eq!(again.status_reason, closed.status_reason);
    let (draft_work, sent_work) = (work[0], work[1]);
    assert_eq!(
        status(draft_work.0, draft_work.1).await,
        (
            ("unbilled".to_string(), None),
            ("unbilled".to_string(), None)
        )
    );
    assert_eq!(
        status(sent_work.0, sent_work.1).await,
        (
            ("invoiced".to_string(), Some(sent)),
            ("invoiced".to_string(), Some(sent))
        )
    );
    let released: (Uuid, Uuid) = sqlx::query_as(
        "SELECT t.actor_person_id, c.actor_person_id FROM time_entry_events t, project_cost_events c
         WHERE t.time_entry_id=$1 AND t.event_kind='released' AND c.project_cost_id=$2 AND c.event_kind='released'",
    )
    .bind(draft_work.0)
    .bind(draft_work.1)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(released, (lawyer, lawyer));
    // Only a release moves invoiced work back, and it changes nothing else.
    let mut tx = pg.pool().begin().await.unwrap();
    sqlx::query(
        "SELECT set_config('navigator.time_entry_actor',$1,true),
                set_config('navigator.time_entry_event_kind','released',true)",
    )
    .bind(lawyer.to_string())
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(sqlx::query(
        "UPDATE time_entry SET billing_status='unbilled', matter_invoice_id=NULL, minutes=5 WHERE id=$1"
    )
    .bind(sent_work.0)
    .execute(&mut *tx)
    .await
    .is_err());
}

#[tokio::test]
#[allow(clippy::large_futures)]
async fn a_draft_edit_keeps_the_invoice_and_changes_only_what_it_names() {
    use crate::postgres::fixtures::{connect, fresh_schema};
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let matter = crate::firm_side::tests::matter(&pg).await;
    let project = matter.project_id;
    let invoice = |status: &'static str, external: &'static str, composition: serde_json::Value| {
        let pg = pg.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO matter_invoice (id, project_id, source, external_id, reference, status, amount_cents,
                   currency, due_on, memo, composition, created_by)
                 VALUES ($1, $2, 'stripe', $3, 'Synthetic draft', $4, 2700, 'USD', '2026-12-01', 'First memo', $5, $6)",
            )
            .bind(id)
            .bind(project)
            .bind(external)
            .bind(status)
            .bind(composition)
            .bind(matter.lawyer)
            .execute(pg.pool())
            .await
            .unwrap();
            id
        }
    };
    let line = |cents: i64| {
        serde_json::json!([{"description": "Consultation", "quantity": 1, "unit_amount_cents": cents,
            "account_code": "200"}])
    };
    let composition = serde_json::json!({"line_items": line(2_700), "coupon": "SYNTHETIC"});
    let draft = invoice("draft", "in_SyntheticEdit", composition.clone()).await;
    let linked = serde_json::json!({"project_cost_links": {"1": Uuid::new_v4()}});
    let linked = invoice("draft", "in_SyntheticLinked", linked).await;
    let sent = invoice("sent", "in_SyntheticIssued", serde_json::json!({})).await;
    crate::postgres::accounting::with_test_db(pg.clone(), async move {
        // A due date alone leaves the amount, memo, and lines as they were.
        let due = NaiveDate::from_ymd_opt(2026, 12, 16);
        let edit = DraftEdit {
            due_on: due,
            ..DraftEdit::default()
        };
        let edited = update_draft(project, draft, &edit).await.unwrap();
        assert_eq!(
            (edited.id, edited.status, edited.amount_cents, edited.due_on),
            (draft, Status::Draft, 2_700, due)
        );
        assert_eq!(edited.memo.as_deref(), Some("First memo"));
        assert_eq!(
            composed(project, draft).await.unwrap(),
            (composition, false)
        );

        // New lines replace the frozen lines and the amount; a cleared memo goes away.
        let edit = DraftEdit {
            due_on: None,
            memo: Some(None),
            lines: Some((line(4_000), 4_000)),
        };
        let edited = update_draft(project, draft, &edit).await.unwrap();
        assert_eq!(
            (edited.amount_cents, edited.due_on, edited.memo),
            (4_000, due, None)
        );
        let (stored, fixed) = composed(project, draft).await.unwrap();
        assert_eq!(stored["line_items"], line(4_000));
        assert_eq!(stored["coupon"], "SYNTHETIC");
        assert!(!fixed);

        // Lines linked to an expense stay as composed; a sent invoice is not edited.
        assert!(composed(project, linked).await.unwrap().1);
        assert!(matches!(
            update_draft(project, sent, &edit).await,
            Err(MatterInvoiceError::Invalid(_))
        ));
        assert!(matches!(
            composed(Uuid::new_v4(), draft).await,
            Err(MatterInvoiceError::NotFound)
        ));
    })
    .await;
}

#[tokio::test]
async fn a_draft_is_not_deleted_off_its_project_unattributed_or_once_paid() {
    use crate::postgres::fixtures::{connect, fresh_schema};
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let matter = crate::firm_side::tests::matter(&pg).await;
    let project = matter.project_id;
    let draft = |created_by: Option<Uuid>| {
        let pg = pg.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO matter_invoice (id, project_id, source, external_id, reference, status, amount_cents,
                   currency, created_by)
                 VALUES ($1, $2, 'stripe', $3, 'Synthetic draft', 'draft', 2700, 'USD', $4)",
            )
            .bind(id)
            .bind(project)
            .bind(format!("in_Synthetic{}", id.simple()))
            .bind(created_by)
            .execute(pg.pool())
            .await
            .unwrap();
            id
        }
    };
    let unattributed = draft(None).await;
    let paid = draft(Some(matter.lawyer)).await;
    sqlx::query(
        "INSERT INTO matter_invoice_payment (id, invoice_id, amount_cents, received_on, source)
         VALUES ($1, $2, 1000, current_date, 'check')",
    )
    .bind(Uuid::new_v4())
    .bind(paid)
    .execute(pg.pool())
    .await
    .unwrap();
    let lawyer = matter.lawyer;
    crate::postgres::accounting::with_test_db(pg.clone(), async move {
        assert!(matches!(
            release_deleted_draft(Uuid::new_v4(), paid, Some(lawyer), "Never sent").await,
            Err(MatterInvoiceError::NotFound)
        ));
        assert!(matches!(
            release_deleted_draft(project, unattributed, None, "Deleted in Stripe").await,
            Err(MatterInvoiceError::Invalid(_))
        ));
        assert!(matches!(
            release_deleted_draft(project, paid, Some(lawyer), "Never sent").await,
            Err(MatterInvoiceError::Invalid(_))
        ));
        // Naming the lawyer who deleted it closes a draft that names none.
        let closed =
            release_deleted_draft(project, unattributed, Some(lawyer), "Deleted by the lawyer")
                .await
                .unwrap();
        assert_eq!(closed.status, Status::Void);
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn refunds_take_their_own_negative_row_within_net_paid() {
    use crate::postgres::fixtures::{connect, fresh_schema};
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let matter = crate::firm_side::tests::matter(&pg).await;
    let project = matter.project_id;
    crate::postgres::accounting::with_test_db(pg.clone(), async move {
        let _store = crate::application_store::ApplicationStore::uninitialized();
        let invoice = record(
            project,
            None,
            &manual(Source::Stripe, "in_refund", Status::Sent, 8_000),
        )
        .await
        .unwrap();
        record_payment(project, invoice.id, None, &stripe_payment(8_000, "pi_paid"))
            .await
            .unwrap();
        let paid = find(project, invoice.id).await.unwrap().unwrap();
        assert_eq!(paid.status, Status::Paid);

        let refund = record_refund(
            project,
            invoice.id,
            None,
            &stripe_refund(
                3_000,
                Source::Stripe,
                "re_sample",
                Some("requested_by_customer"),
            ),
        )
        .await
        .unwrap();
        assert_eq!(refund.1.amount_cents, -3_000, "the ledger row is negative");
        assert_eq!(refund.1.fee_cents, 0);
        let stored = find(project, invoice.id).await.unwrap().unwrap();
        // A refund does not reopen the invoice: the provider snapshot moves
        // status; the paid total simply nets down.
        assert_eq!(stored.status, Status::Paid);
        assert_eq!(stored.amount_paid_cents, 5_000);
        assert_eq!(stored.balance_due_cents(), 0);

        // The same source and external id again returns the first refund.
        let replay = record_refund(
            project,
            invoice.id,
            None,
            &stripe_refund(3_000, Source::Stripe, "re_sample", None),
        )
        .await
        .unwrap();
        assert_eq!(replay.1.id, refund.1.id);
        assert_eq!(payments(invoice.id).await.unwrap().len(), 2);
        // One refund id cannot name two amounts.
        assert!(matches!(
            record_refund(
                project,
                invoice.id,
                None,
                &stripe_refund(2_000, Source::Stripe, "re_sample", None)
            )
            .await,
            Err(MatterInvoiceError::Conflict("refund"))
        ));

        // A refund cannot exceed the invoice's net paid.
        assert!(matches!(
            record_refund(
                project,
                invoice.id,
                None,
                &stripe_refund(5_001, Source::Stripe, "re_over", None)
            )
            .await,
            Err(MatterInvoiceError::Conflict("refund"))
        ));

        // A draft invoice takes no refund, and neither does a
        // non-positive amount.
        let draft = record(
            project,
            None,
            &manual(Source::Check, "chk_draft", Status::Draft, 1_000),
        )
        .await
        .unwrap();
        assert!(matches!(
            record_refund(
                project,
                draft.id,
                None,
                &stripe_refund(100, Source::Check, "re_draft", None)
            )
            .await,
            Err(MatterInvoiceError::Invalid(_))
        ));
        assert!(matches!(
            record_refund(
                project,
                invoice.id,
                None,
                &stripe_refund(0, Source::Stripe, "re_zero", None)
            )
            .await,
            Err(MatterInvoiceError::Invalid(_))
        ));

        // A dispute or out-of-band refund event resolves its invoice from
        // the payment evidence the ledger recorded (ENG-1441).
        assert_eq!(
            for_payment_external(&["ch_none".into()]).await.unwrap(),
            None
        );
        assert_eq!(
            for_payment_external(&["ch_paid".into(), "pi_paid".into()])
                .await
                .unwrap(),
            Some((project, invoice.id))
        );
        shared_payment_external_is_ambiguous(project, invoice.id).await;
    })
    .await;
}

fn stripe_payment(amount_cents: i64, external_id: &str) -> NewPayment {
    NewPayment {
        amount_cents,
        received_on: Utc::now().date_naive(),
        source: Source::Stripe,
        external_id: Some(external_id.into()),
        payer: None,
        memo: None,
        client_visible: false,
    }
}

fn stripe_refund(
    amount_cents: i64,
    source: Source,
    external_id: &str,
    memo: Option<&str>,
) -> NewRefund {
    NewRefund {
        amount_cents,
        received_on: Utc::now().date_naive(),
        source,
        external_id: external_id.into(),
        payer: None,
        memo: memo.map(str::to_owned),
        client_visible: false,
        fee_cents: 0,
    }
}

/// The same payment external id on two invoices cannot be disambiguated, so
/// the lookup declines to guess.
async fn shared_payment_external_is_ambiguous(project: uuid::Uuid, first_invoice: uuid::Uuid) {
    let second = record(
        project,
        None,
        &manual(Source::Stripe, "in_second", Status::Sent, 2_000),
    )
    .await
    .unwrap();
    record_payment(
        project,
        second.id,
        None,
        &stripe_payment(2_000, "pi_shared"),
    )
    .await
    .unwrap();
    let _ = record_payment(
        project,
        first_invoice,
        None,
        &stripe_payment(100, "pi_shared"),
    )
    .await
    .unwrap();
    assert_eq!(
        for_payment_external(&["pi_shared".into()]).await.unwrap(),
        None
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One invoice is walked from unshared to attached.
async fn an_invoice_pdf_attaches_once_to_a_shared_invoice_whose_total_it_confirms() {
    use crate::postgres::fixtures::{connect, fresh_schema};
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let project = crate::firm_side::tests::matter(&pg).await.project_id;
    let document = |name: &'static str| {
        let pg = pg.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO asset (storage_key, content_type, byte_size, sha256_hex, project_id, filename, kind, visibility)
                 VALUES ($1, 'application/pdf', 1, $1, $2, $1, 'invoice', 'client') RETURNING id",
            )
            .bind(name)
            .bind(project)
            .fetch_one(pg.pool())
            .await
            .unwrap()
        }
    };
    let (pdf, second_pdf) = (
        document("invoice-1001.pdf").await,
        document("invoice-1002.pdf").await,
    );
    crate::postgres::accounting::with_test_db(pg.clone(), async move {
        let shared = |external_id: &'static str, source| NewRecord {
            client_visible: true,
            ..manual(source, external_id, Status::Sent, 8_000)
        };
        let hidden = record(
            project,
            None,
            &manual(Source::Check, "1000", Status::Sent, 8_000),
        )
        .await
        .unwrap();
        let invoice = record(project, None, &shared("1001", Source::Check))
            .await
            .unwrap();
        let twin = record(project, None, &shared("1002", Source::Wire))
            .await
            .unwrap();
        assert!(!hidden.visible_to_client());
        assert_eq!(invoice_pdf_storage_key(&invoice).await.unwrap(), None);

        let confirmed = |document_id, number: &str, amount_cents| AttachInvoicePdf {
            document_id,
            invoice_number: number.into(),
            amount_cents,
            currency: "USD".into(),
        };
        let attach =
            |invoice, input| async move { attach_invoice_pdf(project, invoice, &input).await };
        assert_eq!(
            refused(attach(invoice.id, confirmed(pdf, "  ", 8_000)).await),
            "supply the number printed on the invoice PDF"
        );
        assert!(matches!(
            attach(Uuid::new_v4(), confirmed(pdf, "INV-1001", 8_000)).await,
            Err(MatterInvoiceError::NotFound)
        ));
        let unconfirmed =
            "select a shared, issued non-Stripe invoice and confirm its total and currency";
        assert_eq!(
            refused(attach(hidden.id, confirmed(pdf, "INV-1001", 8_000)).await),
            unconfirmed
        );
        assert_eq!(
            refused(attach(invoice.id, confirmed(pdf, "INV-1001", 7_999)).await),
            unconfirmed
        );
        assert_eq!(
            refused(attach(invoice.id, confirmed(Uuid::new_v4(), "INV-1001", 8_000)).await),
            "select an unlinked, shared invoice PDF on this Project"
        );

        for _ in 0..2 {
            let attached = attach(invoice.id, confirmed(pdf, " INV-1001 ", 8_000))
                .await
                .unwrap();
            assert_eq!(attached.invoice_document_id, Some(pdf));
            assert_eq!(attached.invoice_number.as_deref(), Some("INV-1001"));
        }
        let attached = find(project, invoice.id).await.unwrap().unwrap();
        assert_eq!(
            invoice_pdf_storage_key(&attached).await.unwrap().as_deref(),
            Some("invoice-1001.pdf")
        );
        // A Stripe invoice is served from Stripe, whatever else is recorded.
        let hosted = MatterInvoice {
            source: Source::Stripe,
            ..attached
        };
        assert_eq!(invoice_pdf_storage_key(&hosted).await.unwrap(), None);
        // One PDF answers for one invoice, and an attached invoice keeps its PDF.
        assert!(matches!(
            attach(twin.id, confirmed(pdf, "INV-1001", 8_000)).await,
            Err(MatterInvoiceError::Conflict("invoice document"))
        ));
        assert_eq!(
            refused(attach(invoice.id, confirmed(second_pdf, "INV-1002", 8_000)).await),
            "select an unlinked, shared invoice PDF on this Project"
        );
    })
    .await;
}

#[tokio::test]
async fn every_refused_invoice_statement_reaches_the_caller() {
    use crate::fault_sweep_tests::sweep;
    crate::test_support::with_postgres(async {
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        let matter = crate::firm_side::tests::matter(&pg).await;
        let (project, client, lawyer) = (matter.project_id, matter.client, matter.lawyer);
        sweep(&pg, "pending draft", move |_, _| async move {
            let composition = serde_json::json!({"lines": ["Synthetic"]});
            let plan = draft_plan(project, client, Uuid::new_v4(), 3_500, composition);
            insert_pending(&plan).await.is_err()
        })
        .await;

        let direct = pg.clone();
        sweep(&pg, "deleted draft", move |_, _| {
            let direct = direct.clone();
            async move {
                let draft = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO matter_invoice (id, project_id, source, external_id, reference, \
                     status, amount_cents, currency, created_by) \
                     VALUES ($1, $2, 'stripe', $3, 'Synthetic draft', 'draft', 2700, 'USD', $4)",
                )
                .bind(draft)
                .bind(project)
                .bind(format!("in_{}", draft.simple()))
                .bind(lawyer)
                .execute(direct.pool())
                .await
                .unwrap();
                let released = release_deleted_draft(project, draft, Some(lawyer), "Never sent");
                released.await.is_err()
            }
        })
        .await;

        let invoice = record(
            project,
            None,
            &NewRecord {
                client_visible: true,
                ..manual(Source::Check, "1001", Status::Sent, 8_000)
            },
        )
        .await
        .unwrap()
        .id;
        let pdf: Uuid = sqlx::query_scalar(
            "INSERT INTO asset (storage_key, content_type, byte_size, sha256_hex, project_id, \
             filename, kind, visibility) VALUES ('invoice.pdf', 'application/pdf', 1, 'digest', \
             $1, 'invoice.pdf', 'invoice', 'client') RETURNING id",
        )
        .bind(project)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        sweep(&pg, "invoice PDF", move |_, _| async move {
            let input = AttachInvoicePdf {
                document_id: pdf,
                invoice_number: "INV-1001".into(),
                amount_cents: 8_000,
                currency: "USD".into(),
            };
            attach_invoice_pdf(project, invoice, &input).await.is_err()
        })
        .await;

        // An invoice recorded without a reference is named after its issuer.
        let unnamed = NewRecord {
            reference: None,
            ..manual(Source::Stripe, "in_unnamed", Status::Sent, 1_000)
        };
        let unnamed = record(project, None, &unnamed).await.unwrap();
        assert_eq!(unnamed.reference, "Stripe invoice in_unnamed");
    })
    .await;
}
