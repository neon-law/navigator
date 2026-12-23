//! Accessors whose rows cannot be read or written answer with a failure, never with an empty or finished result.

use super::{count, hide_table, restore_table, with_postgres};
use crate::application_store::ApplicationStore;
use crate::persons::{self, NewPerson, Role};
use crate::postgres::PostgresDb;
use crate::test_support::{
    dri_person, refuse_writes, seed_firm_with_new_brand, seed_notation, seed_project_on_firm,
};
use uuid::Uuid;

fn day(day: u32) -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
}

/// A release that loses its database says so. A caller that read an empty
/// answer here would delete calendars or treat a letter as unsigned.
#[tokio::test]
async fn a_closed_database_is_never_an_empty_answer() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, dri) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let project = seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        assert_eq!(
            crate::deadline_calendar::open_projects().await.unwrap(),
            vec![(project.id, project.code.clone())]
        );
        assert!(crate::fi_import::native_pool().await.is_ok());
        let term = crate::contingency_terms::NewContingencyTerm {
            effective_on: day(1),
            costs_deducted: crate::contingency_terms::CostsDeducted::BeforeFee,
            tiers: Vec::new(),
            rate_cents_per_hour: None,
            fee_agreement_notation_id: Uuid::new_v4(),
        };
        pg.pool().close().await;

        assert!(crate::deadline_calendar::open_projects().await.is_err());
        assert!(matches!(
            crate::fi_import::native_pool().await,
            Err(crate::fi_import::FiImportError::Storage)
        ));
        let firms = [firm];
        let access = crate::project_collaboration::CollaborationConnections::for_firms(&firms);
        assert!(access.await.is_err());
        let detached = crate::project_collaboration::quarantine(
            project.id,
            firm,
            dri,
            crate::project_collaboration::Provider::Slack,
            false,
        );
        assert!(detached.await.is_err());
        let renamed =
            crate::project_code_rename::rename_project_code(&db, project.id, "sample-renamed");
        assert!(matches!(
            renamed.await,
            Err(crate::project_code_rename::RenameCodeError::Db(_))
        ));
        let recorded = crate::contingency_terms::record(&pg, project.id, dri, &term).await;
        assert!(recorded.is_err());
        let signed = crate::onboarding::filed_signing_methods(&pg, &[project.id]).await;
        assert!(signed.is_err());
        assert!(
            crate::workspace_credit::project_trust_movements(&db, project.id)
                .await
                .is_err()
        );
    })
    .await;
}

/// Verified onboarding letters are recorded only while the Notation history
/// can be checked, and never under a blank provider reference.
#[tokio::test]
async fn a_signed_letter_is_not_recorded_without_its_provider_reference_or_history() {
    use crate::onboarding::{
        reconcile_docusign_retainer, record_attested_document, record_verified_document,
        AttestedDocument, VerifiedDocument, VerifiedDocusignRetainer,
    };
    with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let id = Uuid::new_v4();
        let digest = "a".repeat(64);
        let mut verified = VerifiedDocument {
            asset_id: id,
            project_id: id,
            firm_id: id,
            client_id: id,
            client_email: "sample@example.com",
            sha256: &digest,
            request_id: "not a request",
            account_email: "firm@example.com",
            signed_on: day(1),
            actor: id,
        };
        assert!(!record_verified_document(&pg, &verified, false)
            .await
            .unwrap());
        let mut retainer = VerifiedDocusignRetainer {
            asset_id: id,
            project_id: id,
            firm_id: id,
            client_id: id,
            client_email: "sample@example.com",
            slug: "sample",
            sha256: &digest,
            envelope_id: Uuid::nil(),
            completed_at: chrono::Utc::now().fixed_offset(),
        };
        assert!(!reconcile_docusign_retainer(&pg, &retainer, true)
            .await
            .unwrap());
        let attested = AttestedDocument {
            asset_id: id,
            project_id: id,
            firm_id: id,
            client_id: id,
            client_email: "sample@example.com",
            sha256: &digest,
            method: model::documents::AttestedMethod::DocusignCountersign,
            envelope_id: Some(id),
            account_email: "firm@example.com",
            client_signed_on: day(1),
            firm_signed_on: day(1),
            actor: id,
        };
        assert_eq!(count(&pg, "SELECT count(*) FROM signature").await, 0);
        pg.pool().close().await;
        let request = "b".repeat(40);
        verified.request_id = &request;
        retainer.envelope_id = id;
        for outcome in [
            record_verified_document(&pg, &verified, false).await,
            record_attested_document(&pg, &attested, false).await,
            reconcile_docusign_retainer(&pg, &retainer, true).await,
        ] {
            assert!(matches!(outcome, Err(sqlx::Error::Configuration(_))));
        }
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One matter carries every refused write.
async fn a_refused_write_is_reported_and_leaves_no_row() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let notation = seed_notation(&db).await;
        let person = dri_person(&db).await;
        let project: Uuid = sqlx::query_scalar("SELECT project_id FROM notation")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        let entity: Uuid = sqlx::query_scalar("SELECT entity_id FROM project")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        let place: Uuid = sqlx::query_scalar("SELECT jurisdiction_id FROM entity LIMIT 1")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        let address = crate::addresses::NewAddress {
            line1: "1 Sample Way".into(),
            city: "Sample City".into(),
            region: "NV".into(),
            postal_code: "00000".into(),
            country: "US".into(),
            entity_id: Some(entity),
            ..Default::default()
        };
        let address = crate::addresses::create(&db, &address).await.unwrap().id;
        let tables = [
            "signature",
            "notarization",
            "playbook",
            "credential",
            "mailroom",
            "iolta_account",
            "person_calendar",
            "estate_asset",
            "cap_table_holding",
        ];
        for table in tables {
            refuse_writes(&pg, table).await;
        }
        let provider = crate::signatures::SignatureProvider::DocuSign;
        let request = crate::signatures::record_request(&db, notation, provider, "synthetic").await;
        assert!(matches!(
            request,
            Err(crate::signatures::SignatureError::Postgres(_))
        ));
        let request =
            crate::notarizations::record_request(&db, notation, provider, "synthetic").await;
        assert!(matches!(
            request,
            Err(crate::notarizations::NotarizationError::Postgres(_))
        ));
        let playbook = crate::playbooks::NewPlaybook {
            entity_id: entity,
            name: "Sample Playbook",
            positions: &[],
        };
        let playbook = crate::playbooks::create(&db, &playbook).await;
        assert!(matches!(
            playbook,
            Err(crate::playbooks::PlaybookError::Postgres(_))
        ));
        let credential = crate::credentials::grant(&db, person, place, "ZZ-1").await;
        assert!(matches!(
            credential,
            Err(crate::credentials::CredentialError::Authority(_))
        ));
        let mailroom = crate::mailrooms::find_or_create(&db, "Sample Mailroom", address).await;
        assert!(mailroom.is_err());
        let mirror = crate::iolta_accounts::UpsertIoltaAccount {
            jurisdiction_id: place,
            external_account_id: "sample-account".into(),
            external_account_code: None,
            name: "Sample Trust".into(),
            currency: "USD".into(),
            balance_cents: 0,
            mirrored_at: chrono::Utc::now(),
        };
        let mirrored = crate::iolta_accounts::upsert(&db, &mirror).await;
        assert!(!matches!(
            mirrored,
            Ok(_) | Err(crate::iolta_accounts::IoltaAccountError::JurisdictionTaken { .. })
        ));
        let calendar = ["sample", "group.calendar.google.com"].join("@");
        let booking = crate::attorney_calendars::register(
            &pg,
            person,
            &calendar,
            crate::attorney_calendars::CalendarKind::Booking,
        );
        assert!(matches!(
            booking.await,
            Err(crate::attorney_calendars::AttorneyCalendarError::Unavailable)
        ));
        let asset = crate::estate_assets::EstateAssetFields {
            category: "Sample home".into(),
            description: "Sample home".into(),
            passes_by: crate::estate_assets::PASSES_BY[0].into(),
            funding_state: crate::estate_assets::FUNDING_STATES[0].into(),
            note: None,
        };
        let asset = crate::estate_assets::insert(&db, project, &asset).await;
        assert!(matches!(
            asset,
            Err(crate::estate_assets::EstateAssetError::Postgres(_))
        ));
        let holding = crate::cap_table_holdings::CapTableHoldingFields {
            holder: crate::project_references::Party::person(person),
            share_class: "Common".into(),
            shares: 1,
            vesting_note: None,
        };
        let holding = crate::cap_table_holdings::insert(&db, project, &holding).await;
        assert!(matches!(
            holding,
            Err(crate::cap_table_holdings::CapTableHoldingError::Postgres(_))
        ));
        for table in tables {
            let rows = format!("SELECT count(*) FROM {table}");
            let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(rows))
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(rows, 0);
        }
    })
    .await;
}

#[tokio::test]
async fn an_unreadable_project_folder_or_person_table_is_reported() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, dri) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let project = seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        let client = persons::create(&db, &NewPerson::new("Sample Client", "sample@example.com"))
            .await
            .unwrap()
            .id;
        let mut deadline = crate::project_deadlines::create(
            &db,
            &crate::project_deadlines::NewDeadline {
                project_id: project.id,
                title: Some("Sample deadline".into()),
                description: None,
                due_at: "2026-12-30T20:00:00Z".into(),
                due_on: None,
                hearing: None,
                effort_minutes: None,
                filing: None,
                authority_kind: "internal".into(),
                authority: "Sample practice".into(),
                source: "lawyer".into(),
                source_document_id: None,
                owner_person_id: Some(dri),
                calendar_role: "firm".into(),
                category: None,
                internal_lead_days: None,
                client_lead_days: None,
                replay_key: None,
            },
        )
        .await
        .unwrap();
        let zone = chrono_tz::America::Los_Angeles;
        deadline.due_on = None;
        let rows = [deadline];
        let clocks = async || {
            crate::deadline_clocks::DeadlineClocks::for_project(&db, &project, zone, &rows).await
        };
        assert_eq!(clocks().await.unwrap().calendar(), zone);
        hide_table(&pg, "deadline_proposal").await;
        assert!(clocks().await.is_err());
        restore_table(&pg, "deadline_proposal").await;

        let shared = async || {
            crate::project_references::shared_contact_projects(&db, Some(dri), Role::Owner, client)
                .await
        };
        crate::projects::add_participation(&db, project.id, dri, "lawyer")
            .await
            .unwrap();
        assert!(shared().await.is_ok());
        hide_table(&pg, "project_reference").await;
        assert!(shared().await.is_err());
        restore_table(&pg, "project_reference").await;

        hide_table(&pg, "person_mailbox").await;
        let holder = crate::postgres::people::mailbox_holder(&pg, "sample@example.com").await;
        assert!(matches!(holder, Err(persons::PersonError::Postgres(_))));
        restore_table(&pg, "person_mailbox").await;

        hide_table(&pg, "asset").await;
        let service = crate::project_service::NewService {
            project_id: project.id,
            document_id: Uuid::new_v4(),
            recipient: "Sample Contact".into(),
            recipient_person_id: None,
            recipient_entity_id: None,
            counsel_for: None,
            method: "personal".into(),
            served_on: "2026-12-01".into(),
            address: "1 Sample Way".into(),
            declarant: "Sample Declarant".into(),
            declarant_person_id: None,
            letter_id: None,
            sent_email_id: None,
        };
        assert!(crate::project_service::create(&db, &service).await.is_err());
        restore_table(&pg, "asset").await;
        assert_eq!(count(&pg, "SELECT count(*) FROM project_service").await, 0);
    })
    .await;
}
