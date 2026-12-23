//! Requests the store declines on their own terms: a value out of range, a record that is not there, or a caller who
//! may not see it. Each refusal names its reason, and none of them writes.

use super::{count, with_postgres};
use crate::application_store::ApplicationStore;
use crate::persons::{self, NewPerson, Role};
use crate::postgres::PostgresDb;
use crate::test_support::{seed_firm_with_new_brand, seed_project_on_firm};
use uuid::Uuid;

fn day(day: u32) -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
}

#[test]
fn values_outside_their_range_have_no_reading() {
    assert!(crate::addresses::AddressPoint::new(-180.5, 0.0).is_none());
    assert!(crate::addresses::AddressPoint::new(0.0, 90.5).is_none());
    assert!(crate::addresses::AddressPoint::new(-119.8, 39.5).is_some());
    assert_eq!(
        crate::matter_invoices::project_scope_from_reference("Matter  "),
        None
    );
    assert_eq!(
        crate::matter_workspace::path("sample-litigation"),
        "/app/projects/sample-litigation/workspace"
    );
}

#[test]
fn only_confirmed_costs_count_as_advanced() {
    let cost = |status: &str, amount_cents| crate::project_costs::ProjectCost {
        id: Uuid::nil(),
        project_id: Uuid::nil(),
        occurred_on: day(1),
        payee: "Sample Vendor".into(),
        description: "Filing fee".into(),
        amount_cents,
        currency: "USD".into(),
        amount_status: status.into(),
        billing_status: "unbilled".into(),
        receipt_document_id: Uuid::nil(),
        source_reference: None,
        matter_invoice_id: None,
        inserted_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    let costs = [
        cost("confirmed", 2_500),
        cost("estimated", 9_900),
        cost("confirmed", 100),
    ];
    assert_eq!(
        crate::matter_projections::costs_advanced_cents(&costs),
        2_600
    );
}

#[tokio::test]
async fn an_address_is_reused_for_its_own_party_and_added_for_another_street() {
    use crate::addresses::{self, NewAddress};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let (firm, person) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let project = seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        let new = |line1: &str, person_id, entity_id| NewAddress {
            line1: line1.into(),
            city: "Sample City".into(),
            region: "NV".into(),
            postal_code: "00000".into(),
            country: "US".into(),
            person_id,
            entity_id,
            ..Default::default()
        };
        let mine = new("1 Sample Way", Some(person), None);
        let (first, created) = addresses::find_or_create_for_person(&db, &mine)
            .await
            .unwrap();
        assert!(created);
        let again = addresses::find_or_create_for_person(&db, &mine)
            .await
            .unwrap();
        assert_eq!((again.0.id, again.1), (first.id, false));
        let next = new("2 Sample Way", Some(person), None);
        let (other, created) = addresses::find_or_create_for_person(&db, &next)
            .await
            .unwrap();
        assert!(created && other.id != first.id);
        let entity = new("1 Sample Way", None, Some(project.entity_id));
        let (first, created) = addresses::find_or_create_for_entity(&db, &entity)
            .await
            .unwrap();
        assert!(created);
        let next = new("2 Sample Way", None, Some(project.entity_id));
        let (other, created) = addresses::find_or_create_for_entity(&db, &next)
            .await
            .unwrap();
        assert!(created && other.id != first.id);
        assert!(addresses::for_parties(&[], &[]).await.unwrap().is_empty());
        let both = addresses::for_parties(&[person], &[project.entity_id])
            .await
            .unwrap();
        assert_eq!(both.len(), 4);
    })
    .await;
}

#[tokio::test]
async fn an_exchange_takes_one_prompt_and_only_its_own_persons_entries() {
    use crate::assistant_chat::{create, finish_exchange, start_exchange};
    use crate::assistant_turns::{NewTurn, TurnKind};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (_, person) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let stranger = NewPerson::new("Sample Contact", "sample@example.com");
        let stranger = persons::create(&db, &stranger).await.unwrap().id;
        let turn = |person_id, kind| NewTurn {
            person_id,
            kind,
            content: "sample".into(),
            tool_name: None,
            input_tokens: None,
            output_tokens: None,
        };
        let chat = create(&pg, person).await.unwrap().id;
        let reply = start_exchange(&pg, chat, turn(person, TurnKind::Reply)).await;
        assert!(reply.unwrap().is_none());
        let prompt = start_exchange(&pg, chat, turn(person, TurnKind::Prompt))
            .await
            .unwrap()
            .unwrap();
        assert!(!finish_exchange(&pg, person, chat, prompt.id, &[])
            .await
            .unwrap());
        let foreign = [turn(stranger, TurnKind::Reply)];
        assert!(!finish_exchange(&pg, person, chat, prompt.id, &foreign)
            .await
            .unwrap());
        assert_eq!(count(&pg, "SELECT count(*) FROM assistant_turn").await, 1);
        let own = [turn(person, TurnKind::Reply)];
        assert!(finish_exchange(&pg, person, chat, prompt.id, &own)
            .await
            .unwrap());
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One matter answers every refusal.
async fn a_record_that_is_not_there_or_not_yours_is_refused_by_name() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, dri) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let project = seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        let nobody = Uuid::new_v4();

        let top_up = crate::credit_top_ups::NewTopUp {
            person_id: dri,
            email: "sample@example.com",
            project_id: project.id,
            firm_id: firm,
            account_id: "acct_sample",
            top_up_cents: 999,
        };
        assert!(matches!(
            crate::credit_top_ups::open(&pg, &top_up, chrono::Utc::now()).await,
            Err(crate::credit_top_ups::TopUpError::BelowMinimum)
        ));
        assert_eq!(count(&pg, "SELECT count(*) FROM purchase").await, 0);

        let expunge = crate::expunge_records::NewExpunge {
            project_id: project.id,
            path: "sample.pdf",
            category: "convenience",
            authorized_by_person_id: dri,
            head_before: None,
            head_after: None,
            note: None,
        };
        assert!(matches!(
            crate::expunge_records::record(&db, &expunge).await,
            Err(crate::expunge_records::ExpungeRecordError::BadCategory(_))
        ));
        assert!(!crate::expunge_records::exists_for_project(&db, project.id)
            .await
            .unwrap());

        assert!(matches!(
            crate::notations::record_render(&db, nobody, None, None).await,
            Err(crate::notations::NotationError::NotFound(id)) if id == nobody
        ));
        crate::notations::delete_uncommitted(&db, nobody)
            .await
            .unwrap();
        assert!(matches!(
            crate::notation_machine_state::operations::mark_started(&pg, nobody).await,
            Err(crate::notation_machine_state::operations::OperationError::Conflict)
        ));
        assert!(matches!(
            crate::legal_plan_claim_forms::list(&pg, firm, nobody).await,
            Err(crate::legal_plan_claim_forms::Error::NotFound)
        ));
        assert!(matches!(
            crate::person_phones::seed_from_legacy_phone(&db, nobody).await,
            Err(crate::person_phones::PhoneError::PersonMissing(id)) if id == nobody
        ));
        let fields = crate::mail_signatures::MailSignatureFields {
            body: "Sample".into(),
        };
        let signed = crate::mail_signatures::save_for_actor(&db, &pg, dri, nobody, &fields).await;
        assert!(matches!(
            signed,
            Err(crate::mail_signatures::MailSignatureError::NotFound)
        ));
        let slack = crate::firms::slack_notifications::SlackNotification::ProjectUpdates;
        assert!(matches!(
            slack.set(&db, Role::Owner, Some(dri), nobody, true).await,
            Err(crate::firms::FirmError::NoSuchFirm(id)) if id == nobody
        ));
        assert!(crate::firms::with_google_calendar(Vec::new())
            .await
            .unwrap()
            .is_empty());
        let owner = crate::firms::find_by_id(&db, firm).await.unwrap().unwrap();
        let path = crate::firms::forgejo::repository_path(&owner, &project).unwrap();
        assert_eq!(path.repository, project.code);
        let mut elsewhere = project.clone();
        elsewhere.firm_id = Some(nobody);
        assert!(matches!(
            crate::firms::forgejo::repository_path(&owner, &elsewhere),
            Err(crate::firms::forgejo::RepositoryPathError::NotOwned { firm_id, .. })
                if firm_id == firm
        ));
        assert!(!crate::firm_principals::may_price_entry(nobody, project.id)
            .await
            .unwrap());
        assert!(crate::matter_invoices::for_payment_external(&[])
            .await
            .unwrap()
            .is_none());

        let outcome = crate::matter_outcomes::NewMatterOutcome {
            result: crate::matter_outcomes::MatterResult::Settled,
            resolved_on: day(1),
            gross_recovery_cents: 100,
            fee_received_cents: 0,
            costs_recovered_cents: 0,
            iolta_allocation_id: None,
        };
        for reason in ["  ", &"x".repeat(501)] {
            assert!(matches!(
                crate::matter_outcomes::correct(&pg, project.id, dri, &outcome, reason).await,
                Err(crate::matter_outcomes::MatterOutcomeError::Invalid(
                    "correction_reason"
                ))
            ));
        }
    })
    .await;
}

#[tokio::test]
async fn a_plan_name_is_taken_once_and_its_fee_needs_a_benefit() {
    use crate::legal_plans::{add_fee_schedule, create, LegalPlanError, NewLegalPlan};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let plan = NewLegalPlan {
            name: "Sample Plan".into(),
            contact: None,
            portal: None,
            acceptance_sla_hours: None,
            turnaround_sla_days: None,
            reporting_requirements: None,
        };
        let stored = create(&pg, firm, &plan).await.unwrap();
        assert!(matches!(
            create(&pg, firm, &plan).await,
            Err(LegalPlanError::Exists)
        ));
        let fee = crate::legal_plans::NewPlanFeeSchedule {
            firm_id: firm,
            legal_plan_id: stored.id,
            matter_type: crate::legal_plans::PlanMatterType::Letter,
            state: "nv".into(),
            covered_benefit: "  ".into(),
            plan_fee_cents: 100,
            supplemental_hourly_cents: None,
            supplemental_flat_cents: None,
            effective_on: day(1),
        };
        assert!(matches!(
            add_fee_schedule(&pg, &fee).await,
            Err(LegalPlanError::Invalid("covered_benefit"))
        ));
        crate::test_support::refuse_writes(&pg, "legal_plan").await;
        let other = NewLegalPlan {
            name: "Another Plan".into(),
            ..plan
        };
        assert!(matches!(
            create(&pg, firm, &other).await,
            Err(LegalPlanError::Database(_))
        ));
        assert_eq!(count(&pg, "SELECT count(*) FROM legal_plan").await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_matter_folder_binds_only_under_its_recorded_parent() {
    use crate::project_folders::{bind, ProjectFolderError, ProjectFolderSlot as Slot};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let project = seed_project_on_firm(&db, Some(firm), "Sample matter")
            .await
            .id;
        let child = Slot::parse("Costs").unwrap();
        let root = bind(&pg, project, Slot::Root, "root-folder", None, None)
            .await
            .unwrap();
        assert!(matches!(
            bind(&pg, project, Slot::ClientSubmissions, " ", None, None).await,
            Err(ProjectFolderError::InvalidIdentity)
        ));
        let elsewhere = bind(
            &pg,
            project,
            child,
            "child-folder",
            Some(root.id),
            Some("another"),
        );
        assert!(matches!(
            elsewhere.await,
            Err(ProjectFolderError::InvalidParent)
        ));
        let bound = bind(
            &pg,
            project,
            child,
            "child-folder",
            Some(root.id),
            Some("root-folder"),
        );
        assert_eq!(bound.await.unwrap().parent_id, Some(root.id));
    })
    .await;
}
