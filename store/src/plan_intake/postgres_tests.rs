use super::postgres;
use super::*;
use crate::postgres::fixtures::{connect, fresh_schema};

async fn database() -> PostgresDb {
    let (options, database) = fresh_schema().await;
    connect(&options, &database).await
}

pub(crate) fn staged_row(firm_id: Uuid) -> StagedAssignment {
    let now = Utc::now();
    StagedAssignment {
        id: Uuid::now_v7(),
        firm_id,
        conversation_id: Uuid::now_v7(),
        source_message_id: Uuid::now_v7(),
        provider: "synthetic_plan".into(),
        member_name: Some("Synthetic Member".into()),
        member_email: Some("member@example.com".into()),
        member_person_id: Some(Uuid::now_v7()),
        member_entity_id: Some(Uuid::now_v7()),
        plan_member_id: Some("M-1".into()),
        benefit_code: None,
        plan_number: Some("P-1".into()),
        plan_case_number: Some("CASE-1".into()),
        notice_matter_type: Some("Will preparation".into()),
        plan_matter_type: "will".into(),
        plan_state: Some("nv".into()),
        assigned_at: now,
        legal_plan_id: Some(Uuid::now_v7()),
        legal_plan_name: Some("Synthetic Plan".into()),
        plan_portal_only: false,
        fee_covered_benefit: Some("Will".into()),
        fee_plan_fee_cents: Some(15_000),
        fee_supplemental_flat_cents: None,
        fee_supplemental_hourly_cents: Some(25_000),
        fee_effective_on: NaiveDate::from_ymd_opt(2026, 1, 1),
        conflict_summary: vec!["first finding".into(), "second finding".into()],
        conflict_blocking: false,
        conflict_checked: true,
        status: Status::Staged.as_str().into(),
        project_id: None,
        accepted_by: None,
        decided_at: None,
        take_started_at: None,
        decline_reason: None,
        inserted_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn staging_is_idempotent_per_message_and_a_decision_lands_once() {
    let pg = database().await;
    let firm = Uuid::now_v7();
    let row = staged_row(firm);
    let staged = postgres::stage(&pg, &row).await.unwrap();
    assert_eq!(staged.conflict_summary, row.conflict_summary);
    assert_eq!(staged.fee_effective_on, row.fee_effective_on);

    let mut redelivered = staged_row(firm);
    redelivered.source_message_id = row.source_message_id;
    let again = postgres::stage(&pg, &redelivered).await.unwrap();
    assert_eq!(
        again.id, row.id,
        "a redelivered notice re-stages the same row"
    );
    assert_eq!(
        postgres::find_by_source_message(&pg, row.source_message_id)
            .await
            .unwrap()
            .map(|found| found.id),
        Some(row.id)
    );

    let mut declined = staged.clone();
    declined.status = Status::Declined.as_str().into();
    declined.decided_at = Some(Utc::now());
    declined.decline_reason = Some("Synthetic reason".into());
    let decided = postgres::decide(&pg, &declined).await.unwrap();
    assert_eq!(decided.status, "declined");
    assert_eq!(decided.decline_reason.as_deref(), Some("Synthetic reason"));
    assert_eq!(decided.fee_plan_fee_cents, Some(15_000));

    let mut accepted = staged;
    accepted.status = Status::Accepted.as_str().into();
    assert!(matches!(
        postgres::decide(&pg, &accepted).await,
        Err(PlanIntakeError::NotStaged)
    ));
    assert_eq!(
        postgres::find_by_id(&pg, row.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "declined"
    );
    pg.0.close().await;
}

/// A take in progress holds its case against every other assignment and
/// against a decline, until it is released.
#[tokio::test]
async fn a_released_take_frees_its_case_and_can_be_declined() {
    let pg = database().await;
    let firm = Uuid::now_v7();
    let taken = postgres::stage(&pg, &staged_row(firm)).await.unwrap();
    let waiting = postgres::stage(&pg, &staged_row(firm)).await.unwrap();
    let plan = Uuid::now_v7();
    let reserve = async |row: &StagedAssignment| {
        postgres::reserve_case(&pg, row, plan, "case-1", Utc::now()).await
    };
    reserve(&taken).await.unwrap();
    let mut declined = taken.clone();
    declined.status = Status::Declined.as_str().into();
    assert!(matches!(
        reserve(&waiting).await,
        Err(PlanIntakeError::DuplicateCase)
    ));
    assert!(matches!(
        postgres::decide(&pg, &declined).await,
        Err(PlanIntakeError::NotStaged)
    ));

    postgres::release_case(&pg, taken.id).await.unwrap();
    let decided = postgres::decide(&pg, &declined).await.unwrap();
    assert_eq!(decided.status, "declined");
    reserve(&waiting).await.unwrap();

    pg.0.close().await;
    let unreleased = postgres::release_case(&pg, waiting.id).await;
    assert!(matches!(unreleased, Err(PlanIntakeError::Sql(_))));
}

#[tokio::test]
async fn a_firms_queue_is_newest_first_and_its_own() {
    let pg = database().await;
    let firm = Uuid::now_v7();
    let mut older = staged_row(firm);
    older.assigned_at -= Duration::hours(1);
    postgres::stage(&pg, &older).await.unwrap();
    let newer = postgres::stage(&pg, &staged_row(firm)).await.unwrap();
    postgres::stage(&pg, &staged_row(Uuid::now_v7()))
        .await
        .unwrap();

    let queue: Vec<Uuid> = postgres::list_by_firm(&pg, firm)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(queue, vec![newer.id, older.id]);
    pg.0.close().await;
}

// A completed global run can still contain a recorded row failure. Once the
// underlying problem is repaired, a later global run must retry that row.
