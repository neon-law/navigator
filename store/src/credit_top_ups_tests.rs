use super::*;
use crate::test_support::{
    seed_firm_with_new_brand, seed_project_notation, seed_project_on_firm,
    with_native_application_fixture,
};
use crate::workspace_credit::{balance, trust_position};

const ACCOUNT: &str = "acct_synthetictrust";

async fn matter(db: &ApplicationStore) -> (Uuid, Uuid, Uuid) {
    let tag = Uuid::new_v4().simple().to_string();
    let (firm, admin) = seed_firm_with_new_brand(db, &format!("synthetic{}", &tag[..10])).await;
    let project = seed_project_on_firm(db, Some(firm), "Credit top-up matter").await;
    seed_project_notation(db, project.id, admin, Some("onboarding")).await;
    (firm, project.id, admin)
}

fn new_top_up(person_id: Uuid, project_id: Uuid, firm_id: Uuid, cents: i64) -> NewTopUp<'static> {
    NewTopUp {
        person_id,
        email: "client@example.com",
        project_id,
        firm_id,
        account_id: ACCOUNT,
        top_up_cents: cents,
    }
}

async fn checked_out(pg: &PostgresDb, top_up: &CreditTopUp, session: &str) {
    crate::purchases::record_stripe_checkout(
        pg,
        top_up.id,
        session,
        "https://checkout.stripe.com/c/pay/cs_test_synthetic",
        Utc::now(),
    )
    .await
    .unwrap();
}

#[test]
fn the_fee_line_covers_stripes_card_fee_on_the_whole_charge() {
    // $10.00 + $0.61 = $10.61; 2.9% of $10.61 plus 30 cents is $0.6077.
    assert_eq!(processing_fee_cents(1_000), 61);
    assert_eq!(processing_fee_cents(5_000), 181);
}

#[tokio::test]
async fn a_paid_ten_dollar_top_up_credits_and_deposits_exactly_ten_dollars_once() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project, client) = matter(&db).await;
        let top_up = open(&pg, &new_top_up(client, project, firm, 1_000), Utc::now())
            .await
            .unwrap();
        assert_eq!(top_up.charge_cents(), 1_061);
        let small = open(&pg, &new_top_up(client, project, firm, 999), Utc::now()).await;
        assert!(matches!(small, Err(TopUpError::BelowMinimum)));
        // One person holds one open top-up, so another amount waits for it.
        let other = open(&pg, &new_top_up(client, project, firm, 2_000), Utc::now()).await;
        assert!(matches!(other, Err(TopUpError::OpenTopUp)));
        checked_out(&pg, &top_up, "cs_test_paid").await;
        // The return from Checkout and the activation schedule both fire.
        let first = activate(&db, &pg, top_up.id, "cs_test_paid", 61, Utc::now())
            .await
            .unwrap();
        let second = activate(&db, &pg, top_up.id, "cs_test_paid", 61, Utc::now())
            .await
            .unwrap();
        assert!(first.credited);
        assert!(!second.credited);
        assert_eq!(first.fee_difference_cents, 0);
        assert_eq!(
            balance(&pg, firm, project).await.unwrap().settled_micros,
            10_000_000
        );
        let trust = trust_position(&db, project).await.unwrap();
        assert_eq!(trust.deposited_cents, 1_000);
        assert_eq!(trust.unearned_cents(), 1_000);
        assert!(
            !crate::purchases::payment_refresh_queue(&pg, 1_000)
                .await
                .unwrap()
                .iter()
                .any(|purchase| purchase.id == top_up.id),
            "an active top-up has nothing left to confirm"
        );
    })
    .await;
}

#[tokio::test]
async fn an_unpaid_or_expired_checkout_credits_and_deposits_nothing() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project, client) = matter(&db).await;
        let top_up = open(&pg, &new_top_up(client, project, firm, 2_500), Utc::now())
            .await
            .unwrap();
        // Not yet bound to a Checkout: nothing to activate.
        assert!(matches!(
            activate(&db, &pg, top_up.id, "cs_test_open", 73, Utc::now()).await,
            Err(TopUpError::NotFound)
        ));
        checked_out(&pg, &top_up, "cs_test_open").await;
        crate::purchases::expire_stripe_checkout(&pg, top_up.id, "cs_test_open", Utc::now())
            .await
            .unwrap();
        assert!(matches!(
            activate(&db, &pg, top_up.id, "cs_test_open", 73, Utc::now()).await,
            Err(TopUpError::NotFound)
        ));
        assert_eq!(balance(&pg, firm, project).await.unwrap().settled_micros, 0);
        assert_eq!(
            trust_position(&db, project).await.unwrap().deposited_cents,
            0
        );
    })
    .await;
}

#[tokio::test]
async fn a_top_up_under_ten_dollars_is_refused() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project, client) = matter(&db).await;
        assert!(matches!(
            open(&pg, &new_top_up(client, project, firm, 999), Utc::now()).await,
            Err(TopUpError::BelowMinimum)
        ));
    })
    .await;
}

#[tokio::test]
async fn a_fee_difference_is_reported_and_leaves_the_trust_deposit_unchanged() {
    with_native_application_fixture(|db, pg| async move {
        let (firm, project, client) = matter(&db).await;
        let top_up = open(&pg, &new_top_up(client, project, firm, 1_000), Utc::now())
            .await
            .unwrap();
        checked_out(&pg, &top_up, "cs_test_intl").await;
        // An international card costs more than the domestic fee line.
        let activation = activate(&db, &pg, top_up.id, "cs_test_intl", 77, Utc::now())
            .await
            .unwrap();
        assert_eq!(activation.fee_difference_cents, 16);
        assert_eq!(
            fee_differences(&pg, firm).await.unwrap(),
            [(top_up.id, project, 61, 77)]
        );
        assert_eq!(
            trust_position(&db, project).await.unwrap().deposited_cents,
            1_000
        );
    })
    .await;
}
