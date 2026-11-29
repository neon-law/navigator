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
        replacement_state: None,
        currency: "USD".into(),
        issued_on: None,
        due_on: None,
        payer: None,
        memo: None,
        status_reason: None,
        client_visible: false,
        stripe_account_id: None,
        destination: None,
        inserted_at: Utc::now(),
        updated_at: Utc::now(),
    };
    assert_eq!(invoice(Status::Sent, 2_500).balance_due_cents(), 7_500);
    assert_eq!(invoice(Status::Sent, 12_000).balance_due_cents(), 0);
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
    assert!(Status::Sent.is_open() && !Status::Draft.is_open());
    assert_eq!(Source::InPerson.as_str(), "in_person");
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
    let (options, database) = fresh_schema().await.unwrap();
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
    let (options, database) = fresh_schema().await.unwrap();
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
