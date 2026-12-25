//! What small accessors answer when PostgreSQL refuses them, when another
//! writer gets there first, and when the caller asks for something the row
//! cannot hold. Each case checks the exact refusal and what stayed stored.

use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::jurisdictions::{self, NewJurisdiction};
use crate::persons::{self, NewPerson, Role};
use crate::postgres::fixtures::{connect, fresh_schema};
use crate::postgres::PostgresDb;
use crate::test_support::{hide_table, restore_table, until_blocked_by, with_postgres};

mod declined;
mod overtaken;
mod storage;
mod stored;

type Held = (sqlx::Transaction<'static, sqlx::Postgres>, i32);

/// Take `table`'s rows out and hold their return in an open transaction, so
/// the next writer of the same row reads nothing and then waits.
async fn hold_rows(pg: &PostgresDb, table: &str) -> Held {
    let kept = format!(
        "DROP TABLE IF EXISTS kept_row; CREATE TABLE kept_row AS SELECT * FROM {table}; \
         ALTER TABLE {table} DISABLE TRIGGER USER; DELETE FROM {table}; \
         ALTER TABLE {table} ENABLE TRIGGER USER"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(kept))
        .execute(pg.pool())
        .await
        .unwrap();
    let mut tx = pg.pool().begin().await.unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let back = format!("INSERT INTO {table} SELECT * FROM kept_row");
    sqlx::raw_sql(sqlx::AssertSqlSafe(back))
        .execute(&mut *tx)
        .await
        .unwrap();
    (tx, pid)
}

async fn release(pg: &PostgresDb, (tx, pid): Held) {
    until_blocked_by(pg, pid).await;
    tx.commit().await.unwrap();
}

/// `case` is a reserved word, so it is renamed quoted.
async fn rename_case(pg: &PostgresDb, from: &str, to: &str) {
    let rename = format!("ALTER TABLE {from} RENAME TO {to}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(rename))
        .execute(pg.pool())
        .await
        .unwrap();
}

async fn count(pg: &PostgresDb, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pg.pool()).await.unwrap()
}

#[tokio::test]
async fn a_find_or_create_that_loses_the_race_answers_with_the_winners_row() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();

        let first = crate::entity_types::create(&db, "Sample Type")
            .await
            .unwrap();
        let held = hold_rows(&pg, "entity_type").await;
        let (late, ()) = tokio::join!(
            crate::entity_types::find_or_create(&db, "Sample Type"),
            release(&pg, held)
        );
        assert_eq!(late.unwrap().id, first.id);

        let question = crate::questions::NewQuestion::new("sample_question", "Sample?", "string");
        let first = crate::questions::create(&db, &question).await.unwrap();
        let held = hold_rows(&pg, "question").await;
        let (late, ()) = tokio::join!(
            crate::questions::find_or_create(&db, &question),
            release(&pg, held)
        );
        assert_eq!(late.unwrap().id, first.id);

        let address = crate::addresses::create(
            &db,
            &crate::addresses::NewAddress {
                line1: "1 Sample Way".into(),
                city: "Sample City".into(),
                region: "NV".into(),
                postal_code: "00000".into(),
                country: "US".into(),
                entity_id: Some(crate::test_support::seed_entity(&db).await),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let first = crate::mailrooms::create(&db, "Sample Mailroom", address.id)
            .await
            .unwrap();
        let held = hold_rows(&pg, "mailroom").await;
        let (late, ()) = tokio::join!(
            crate::mailrooms::find_or_create(&db, "Sample Mailroom", address.id),
            release(&pg, held)
        );
        assert_eq!(late.unwrap().id, first.id);

        let state =
            jurisdictions::create(&db, &NewJurisdiction::new("Sample State", "ZZ", "state"))
                .await
                .unwrap()
                .id;
        let lawyer = NewPerson::with_role("Sample Lawyer", "sample@example.com", Role::Lawyer);
        let lawyer = persons::create(&db, &lawyer).await.unwrap().id;
        let first = crate::credentials::grant(&db, lawyer, state, "ZZ-1")
            .await
            .unwrap();
        let held = hold_rows(&pg, "credential").await;
        let (late, ()) = tokio::join!(
            crate::credentials::find_or_grant(&db, lawyer, state, "ZZ-2"),
            release(&pg, held)
        );
        let late = late.unwrap();
        assert_eq!(late.id, first.id);
        assert_eq!(late.license_number, "ZZ-1");

        // One state holds one pooled account: the losing mirror names the winner's.
        let mirror = |id: &str| crate::iolta_accounts::UpsertIoltaAccount {
            jurisdiction_id: state,
            external_account_id: id.into(),
            external_account_code: None,
            name: "Sample Trust".into(),
            currency: "USD".into(),
            balance_cents: 0,
            mirrored_at: chrono::Utc::now(),
        };
        crate::iolta_accounts::upsert(&db, &mirror("first"))
            .await
            .unwrap();
        let held = hold_rows(&pg, "iolta_account").await;
        let second = mirror("second");
        let (late, ()) = tokio::join!(
            crate::iolta_accounts::upsert(&db, &second),
            release(&pg, held)
        );
        assert!(matches!(
            late,
            Err(crate::iolta_accounts::IoltaAccountError::JurisdictionTaken { existing, .. })
                if existing == "first"
        ));
        assert_eq!(count(&pg, "SELECT count(*) FROM iolta_account").await, 1);
    })
    .await;
}

#[tokio::test]
async fn an_unwritable_catalog_is_an_error_and_not_a_found_row() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        for table in ["entity_type", "question"] {
            crate::test_support::refuse_writes(&pg, table).await;
        }
        let refused = crate::entity_types::find_or_create(&db, "Sample Type").await;
        assert!(!matches!(
            refused.unwrap_err(),
            crate::entity_types::EntityTypeError::NameTaken
        ));
        let question = crate::questions::NewQuestion::new("sample_question", "Sample?", "string");
        let refused = crate::questions::find_or_create(&db, &question).await;
        assert!(!matches!(
            refused.unwrap_err(),
            crate::questions::QuestionError::CodeTaken
        ));
        for sql in [
            "SELECT count(*) FROM entity_type",
            "SELECT count(*) FROM question",
        ] {
            assert_eq!(count(&pg, sql).await, 0);
        }
    })
    .await;
}

#[tokio::test]
async fn an_archive_receipt_holding_an_unknown_value_is_refused_by_column() {
    use crate::archive_receipts::{claim_next, latest, request, ReceiptError};
    use model::archive_receipts::Phase;
    with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let person = crate::test_support::dri_person(&ApplicationStore::uninitialized()).await;
        let rollout = "sample-rollout-1";
        let now = chrono::Utc::now();
        request(&pg, "staging", "26.12.22", rollout, Phase::Pre, person, now)
            .await
            .unwrap();
        // Values a later release could have written: this one must not guess at them.
        sqlx::raw_sql(
            "DO $$ DECLARE c text; BEGIN FOR c IN SELECT conname FROM pg_constraint \
             WHERE conrelid='archive_receipt'::regclass AND contype='c' \
             LOOP EXECUTE format('ALTER TABLE archive_receipt DROP CONSTRAINT %I', c); END LOOP; END $$; \
             ALTER TABLE archive_receipt DISABLE TRIGGER USER; \
             UPDATE archive_receipt SET generation_id=gen_random_uuid(), inventory_sha256=repeat('a',64), \
             navigator_cutoff_at=now(), forgejo_cutoff_at=now(), verified_at=now(), object_count=1, \
             table_count=1, row_count=1, verification_scope='offsite', state='verified'",
        )
        .execute(pg.pool())
        .await
        .unwrap();
        let read = async || latest(&pg, rollout, Phase::Pre).await;
        assert!(read().await.unwrap().is_some());
        for (change, column) in [
            ("UPDATE archive_receipt SET verification_scope='elsewhere'", "verification_scope"),
            ("UPDATE archive_receipt SET table_count=-1", "table_count"),
            ("UPDATE archive_receipt SET state='paused'", "state"),
        ] {
            sqlx::raw_sql(change).execute(pg.pool()).await.unwrap();
            assert!(matches!(
                read().await,
                Err(ReceiptError::Store(sqlx::Error::ColumnDecode { index, .. })) if index == column
            ));
        }
        sqlx::raw_sql("UPDATE archive_receipt SET state='pending', phase='midway'")
            .execute(pg.pool())
            .await
            .unwrap();
        assert!(matches!(
            claim_next(&pg, now).await,
            Err(ReceiptError::Store(sqlx::Error::ColumnDecode { index, .. })) if index == "phase"
        ));
    })
    .await;
}

#[tokio::test]
async fn an_unreadable_draft_submission_table_never_reports_an_absent_draft() {
    use crate::inbox::InboxError;
    use crate::inbox_draft_submissions::{begin, cancel, claim, complete, find, Scope};
    with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let scope = Scope {
            submission: Uuid::new_v4(),
            actor: Uuid::new_v4(),
            conversation: Uuid::new_v4(),
            mailbox: Uuid::new_v4(),
            message: Uuid::new_v4(),
            thread: "synthetic-thread",
        };
        assert!(matches!(
            begin(scope, "body").await,
            Err(InboxError::NotFound)
        ));
        hide_table(&pg, "inbox_draft_submission").await;
        for outcome in [
            begin(scope, "body").await.map(|_| ()),
            find(scope).await.map(|_| ()),
            claim(scope).await.map(|_| ()),
            cancel(scope).await,
            complete(scope, "synthetic-message").await,
        ] {
            assert!(matches!(outcome, Err(InboxError::Db(_))));
        }
    })
    .await;
}

#[tokio::test]
async fn a_reader_that_cannot_reach_its_rows_never_answers_with_an_empty_list() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
        let project =
            crate::test_support::seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        let person = crate::test_support::dri_person(&db).await;
        let entity = project.entity_id;
        let calendar = chrono_tz::America::Los_Angeles;

        rename_case(&pg, "\"case\"", "hidden_case").await;
        let clocks =
            crate::deadline_clocks::DeadlineClocks::for_project(&db, &project, calendar, &[]);
        assert!(clocks.await.is_err());
        rename_case(&pg, "hidden_case", "\"case\"").await;
        let clocks =
            crate::deadline_clocks::DeadlineClocks::for_project(&db, &project, calendar, &[]);
        assert!(clocks.await.is_ok());

        for table in ["person", "entity"] {
            hide_table(&pg, table).await;
            let granted = crate::entity_roles::grant(&db, person, entity, "manager").await;
            assert!(granted.is_err());
            restore_table(&pg, table).await;
        }
        assert_eq!(
            count(&pg, "SELECT count(*) FROM entity_role WHERE role='manager'").await,
            0
        );

        hide_table(&pg, "firm_forgejo_organization").await;
        assert!(crate::firms::forgejo_membership::firms(&pg).await.is_err());
        restore_table(&pg, "firm_forgejo_organization").await;
        assert!(crate::firms::forgejo_membership::firms(&pg)
            .await
            .unwrap()
            .is_empty());
    })
    .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One matter carries every refused request.
async fn a_request_naming_nothing_on_record_is_refused_and_writes_nothing() {
    use crate::firms::FirmError;
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
        let project =
            crate::test_support::seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        let person = crate::test_support::dri_person(&db).await;
        let nobody = Uuid::new_v4();
        let soon = chrono::Utc::now() + chrono::Duration::hours(1);

        let minted =
            crate::git_access_tokens::mint(&db, person, Some(nobody), "git", "synthetic", soon);
        assert!(minted.await.is_err());
        assert_eq!(count(&pg, "SELECT count(*) FROM git_access_token").await, 0);

        assert!(matches!(
            crate::person_phones::seed_from_legacy_phone(&db, nobody).await,
            Err(crate::person_phones::PhoneError::PersonMissing(id)) if id == nobody
        ));
        assert!(matches!(
            crate::timers::start_timer(&pg, person, project.id, Some("n".repeat(20_000))).await,
            Err(crate::timers::TimerError::Invalid("note"))
        ));
        assert_eq!(count(&pg, "SELECT count(*) FROM timer").await, 0);

        let outlook = model::mail_provider::MailProvider::Outlook {
            tenant_id: Uuid::nil(),
            client_id: Uuid::new_v4(),
        };
        let set = crate::firms::set_mail_provider(&db, Role::Owner, None, firm, outlook);
        assert!(matches!(set.await, Err(FirmError::InvalidMailProvider)));
        let gmail = model::mail_provider::MailProvider::Gmail;
        crate::firms::set_mail_provider(&db, Role::Owner, None, firm, gmail)
            .await
            .unwrap();
        assert_eq!(
            count(
                &pg,
                "SELECT count(*) FROM firm WHERE mail_provider='outlook'"
            )
            .await,
            0
        );
        let drive = crate::firms::set_google_drive(&db, Role::Admin, None, firm, true);
        assert!(matches!(drive.await, Err(FirmError::NotAuthorized)));

        let brand = "synthetic-absent";
        assert!(matches!(
            crate::social_handles::set(&db, brand, "facebook", "not a handle").await,
            Err(crate::social_handles::SocialHandleError::InvalidHandle(_))
        ));
        let now = chrono::Utc::now();
        assert!(matches!(
            crate::social_oauth_attempts::begin(&db, Role::Owner, person, brand, "myspace", now)
                .await,
            Err(crate::social_oauth_attempts::SocialOAuthAttemptError::UnsupportedProvider)
        ));
        crate::test_support::hide_table(&pg, "person_firm_role").await;
        assert!(matches!(
            crate::social_oauth_attempts::begin(
                &db,
                Role::Lawyer,
                person,
                "sample-brand",
                "x",
                now
            )
            .await,
            Err(crate::social_oauth_attempts::SocialOAuthAttemptError::Db(_))
        ));
        crate::test_support::restore_table(&pg, "person_firm_role").await;
        assert!(matches!(
            crate::social_oauth_attempts::consume(&db, "short", now).await,
            Err(crate::social_oauth_attempts::SocialOAuthAttemptError::InvalidState)
        ));
        assert_eq!(
            count(&pg, "SELECT count(*) FROM social_oauth_attempt").await,
            0
        );
    })
    .await;
}

#[tokio::test]
async fn a_firms_labels_are_named_counted_and_owned_before_they_are_assigned() {
    use crate::project_labels::{create, set_assigned, set_retired, LabelError};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
        let project =
            crate::test_support::seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        for (name, category) in [("", "Sample"), ("Sample", " "), ("Sam\nple", "Sample")] {
            assert!(matches!(
                create(&pg, firm, "sample", name, category).await,
                Err(LabelError::InvalidDisplay)
            ));
        }
        assert!(matches!(
            set_retired(&pg, firm, "sample", true).await,
            Err(LabelError::Unavailable)
        ));
        create(&pg, firm, "sample", "Sample", "Sample")
            .await
            .unwrap();
        let key = ["sample".to_owned()];
        assert!(matches!(
            set_assigned(&pg, firm, project.id, &[], true).await,
            Err(LabelError::InvalidCount)
        ));
        let assigned = "SELECT count(*) FROM project_label_assignment";
        set_assigned(&pg, firm, project.id, &key, true)
            .await
            .unwrap();
        assert_eq!(count(&pg, assigned).await, 1);
        assert!(set_assigned(&pg, Uuid::new_v4(), project.id, &key, false)
            .await
            .is_err());
        assert_eq!(count(&pg, assigned).await, 1);
        // A retired label can still be taken off a matter.
        set_retired(&pg, firm, "sample", true).await.unwrap();
        set_assigned(&pg, firm, project.id, &key, false)
            .await
            .unwrap();
        assert_eq!(count(&pg, assigned).await, 0);
    })
    .await;
}

#[tokio::test]
async fn staged_time_is_reviewed_once_with_a_note_and_never_twice() {
    use crate::billing_annotations::{
        review_annotation, review_group, stage, Annotation, Decision,
    };
    use crate::time_entries::TimeEntryError;
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let fixture = crate::firm_side::tests::matter(&pg).await;
    let (project, lawyer) = (fixture.project_id, fixture.lawyer);
    let mut ids = Vec::new();
    for letter in ["k", "l", "m"] {
        let mut annotation = Annotation {
            id: Uuid::new_v4(),
            change_id: letter.repeat(32),
            commit_id: "a".repeat(40),
            tenths: 0,
            performed_on: chrono::Utc::now().date_naive(),
        };
        assert!(matches!(
            stage(&pg, project, lawyer, &annotation).await,
            Err(TimeEntryError::Invalid("billing annotation"))
        ));
        annotation.tenths = 2;
        stage(&pg, project, lawyer, &annotation).await.unwrap();
        ids.push(annotation.id);
    }
    let review = async |note: &str, minutes: Option<i32>| {
        let decision = Decision::NoCharge;
        review_annotation(&pg, project, lawyer, ids[0], decision, note, None, minutes).await
    };
    assert!(matches!(
        review(" ", None).await,
        Err(TimeEntryError::Invalid("review note"))
    ));
    assert!(matches!(
        review("Sample work", Some(13)).await,
        Err(TimeEntryError::Invalid(_))
    ));
    let group =
        async |ids: &[Uuid], note: &str| review_group(&pg, project, lawyer, ids, note, false).await;
    for (chosen, note) in [(&ids[..1], "Sample work"), (&ids[..2], "")] {
        assert!(matches!(
            group(chosen, note).await,
            Err(TimeEntryError::Invalid("group review"))
        ));
    }
    let unknown = [ids[1], Uuid::new_v4()];
    assert!(matches!(
        group(&unknown, "Sample work").await,
        Err(TimeEntryError::Conflict)
    ));
    let entries = "SELECT count(*) FROM time_entry";
    assert_eq!(count(&pg, entries).await, 0);

    group(&ids[1..], "Sample work").await.unwrap();
    assert_eq!(count(&pg, entries).await, 2);
    assert!(matches!(
        group(&ids[1..], "Sample work").await,
        Err(TimeEntryError::Conflict)
    ));

    // A second reviewer finishes while this one waits for the row.
    let mut tx = pg.pool().begin().await.unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE billing_annotation SET reviewed_by=$1,reviewed_at=now(),review_note='Sample' WHERE id=$2")
        .bind(lawyer)
        .bind(ids[0])
        .execute(&mut *tx)
    .await
    .unwrap();
    let (late, ()) = tokio::join!(review("Sample work", None), release(&pg, (tx, pid)));
    assert!(matches!(late, Err(TimeEntryError::Conflict)));
    assert_eq!(count(&pg, entries).await, 2);
    pg.pool().close().await;
}

#[tokio::test]
async fn a_daily_allowance_is_reserved_within_the_day_and_settled_within_its_hold() {
    use crate::daily_chat_allowance::{remaining, reserve, settle};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
        let person = crate::test_support::dri_person(&db).await;
        let now = chrono::Utc::now();
        let full = remaining(&pg, person, now).await.unwrap();
        for micros in [0, full + 1] {
            assert!(reserve(&pg, person, firm, micros, now)
                .await
                .unwrap()
                .is_none());
        }
        let hold = reserve(&pg, person, firm, 10, now).await.unwrap().unwrap();
        assert!(matches!(
            settle(&pg, &hold, 11).await,
            Err(sqlx::Error::Protocol(_))
        ));
        assert_eq!(remaining(&pg, person, now).await.unwrap(), full - 10);
        settle(&pg, &hold, 4).await.unwrap();
        assert_eq!(remaining(&pg, person, now).await.unwrap(), full - 4);
        // A repeated settlement is the same answer; a different one is refused.
        settle(&pg, &hold, 4).await.unwrap();
        assert!(matches!(
            settle(&pg, &hold, 5).await,
            Err(sqlx::Error::RowNotFound)
        ));
        assert_eq!(remaining(&pg, person, now).await.unwrap(), full - 4);
    })
    .await;
}

#[tokio::test]
async fn a_legal_plan_name_belongs_to_one_plan_and_fees_need_a_state_code() {
    use crate::legal_plans::PlanMatterType;
    use crate::legal_plans::{create, fee_history, resolve_fee, LegalPlanError, NewLegalPlan};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
        let input = NewLegalPlan {
            name: "Sample Plan".into(),
            contact: None,
            portal: None,
            acceptance_sla_hours: None,
            turnaround_sla_days: None,
            reporting_requirements: None,
        };
        let plan = create(&pg, firm, &input).await.unwrap();
        let today = chrono::Utc::now().date_naive();
        let kind = PlanMatterType::Letter;
        assert!(matches!(
            fee_history(&pg, firm, plan.id, kind, "Nevada").await,
            Err(LegalPlanError::Invalid("state"))
        ));
        assert!(matches!(
            resolve_fee(&pg, firm, plan.id, kind, "Nevada", today).await,
            Err(LegalPlanError::Invalid("state"))
        ));
        let mut again = input.clone();
        again.name = "SAMPLE PLAN".into();
        assert!(matches!(
            create(&pg, firm, &again).await,
            Err(LegalPlanError::Exists)
        ));
        assert_eq!(count(&pg, "SELECT count(*) FROM legal_plan").await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_project_folder_binds_once_under_its_own_parent() {
    use crate::project_folders::{bind, clear_verification, ProjectFolderError, ProjectFolderSlot};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
        let project = crate::test_support::seed_project_on_firm(&db, Some(firm), "Sample matter")
            .await
            .id;
        let root = ProjectFolderSlot::Root;
        let orphan = bind(
            &pg,
            project,
            root,
            "sample-drive",
            Some(Uuid::new_v4()),
            None,
        )
        .await;
        assert!(matches!(orphan, Err(ProjectFolderError::InvalidParent)));
        assert!(matches!(
            clear_verification(&pg, project, root, "sample-drive").await,
            Err(ProjectFolderError::BindingConflict)
        ));
        assert!(matches!(
            bind(&pg, Uuid::new_v4(), root, "sample-drive", None, None).await,
            Err(ProjectFolderError::Database(_))
        ));
        let bound = bind(&pg, project, root, "sample-drive", None, None)
            .await
            .unwrap();

        // The drive's own uniqueness fires first: the same binding converges and another slot conflicts.
        let submissions = ProjectFolderSlot::ClientSubmissions;
        let taken = bind(&pg, project, submissions, "sample-drive", None, None).await;
        assert!(matches!(taken, Err(ProjectFolderError::BindingConflict)));
        bind(&pg, project, submissions, "other-drive", None, None)
            .await
            .unwrap();
        let taken = bind(&pg, project, submissions, "sample-drive", None, None).await;
        assert!(matches!(taken, Err(ProjectFolderError::BindingConflict)));
        let again = bind(&pg, project, root, "sample-drive", None, None)
            .await
            .unwrap();
        assert_eq!(again.id, bound.id);
        assert_eq!(count(&pg, "SELECT count(*) FROM project_folder").await, 2);
    })
    .await;
}

#[tokio::test]
async fn an_hourly_rate_is_never_recorded_over_another_or_past_a_refused_write() {
    use crate::attorney_rates::{
        import_project_seed, set_hourly_rate, FeeStructureError, NewAttorneyRate,
    };
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let fixture = crate::firm_side::tests::matter(&pg).await;
    let (project, lawyer) = (fixture.project_id, fixture.lawyer);
    let email: String = sqlx::query_scalar("SELECT email::text FROM person WHERE id=$1")
        .bind(lawyer)
        .fetch_one(pg.pool())
        .await
        .unwrap();
    let seed = format!(
        "lookup_fields: [person.email, effective_on]\nrecords:\n  - person: {{ email: {email} }}\n    hourly_rate_cents: 30000\n    effective_on: 2026-01-01\n"
    );
    let rate = NewAttorneyRate {
        person_id: lawyer,
        project_id: Some(project),
        hourly_rate_cents: 25_000,
        effective_on: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
    };
    let rates = "SELECT count(*) FROM attorney_rate";

    crate::test_support::refuse_writes(&pg, "attorney_rate").await;
    let import = import_project_seed(&pg, project, &seed, false).await;
    assert!(matches!(import, Err(FeeStructureError::Database(_))));
    let set = set_hourly_rate(&pg, rate.clone()).await;
    assert!(matches!(set, Err(FeeStructureError::Database(_))));
    crate::test_support::accept_writes(&pg, "attorney_rate").await;
    assert_eq!(count(&pg, rates).await, 0);

    // Another session records different terms for the date while the import runs.
    set_hourly_rate(&pg, rate).await.unwrap();
    let held = hold_rows(&pg, "attorney_rate").await;
    let (import, ()) = tokio::join!(
        import_project_seed(&pg, project, &seed, false),
        release(&pg, held)
    );
    assert!(matches!(import, Err(FeeStructureError::Conflict)));
    let kept: i32 = sqlx::query_scalar("SELECT hourly_rate_cents FROM attorney_rate")
        .fetch_one(pg.pool())
        .await
        .unwrap();
    assert_eq!(kept, 25_000);
    pg.pool().close().await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_proposal_changed_while_it_is_approved_is_reviewed_again() {
    use crate::billing_annotations::Decision;
    use crate::time_proposals::{
        add, approve, discard, find, Approval, NewProposal, ProposalError,
    };
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let fixture = crate::firm_side::tests::matter(&pg).await;
    let (project, lawyer) = (fixture.project_id, fixture.lawyer);
    let request = NewProposal {
        request_id: Uuid::new_v4(),
        timekeeper_id: lawyer,
        performed_on: chrono::Utc::now().date_naive(),
        minutes: 30,
        narrative: "Synthetic call".into(),
        activity: None,
    };
    let id = add(&pg, project, lawyer, &request).await.unwrap().id;
    let mut approval = Approval {
        decision: Decision::NoCharge,
        claim_id: None,
        narrative: Some(" ".into()),
        minutes: None,
        rate_cents: None,
    };
    assert!(matches!(
        approve(&pg, project, lawyer, id, &approval).await,
        Err(ProposalError::Invalid(_))
    ));
    approval.narrative = None;

    let mut tx = pg.pool().begin().await.unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE time_entry_proposal SET minutes=60 WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let (late, ()) = tokio::join!(
        approve(&pg, project, lawyer, id, &approval),
        release(&pg, (tx, pid))
    );
    assert!(matches!(late, Err(ProposalError::Decided(_))));
    let now = find(&pg, project, id).await.unwrap().unwrap();
    assert_eq!((now.status.as_str(), now.minutes), ("pending_review", 60));
    assert_eq!(count(&pg, "SELECT count(*) FROM time_entry").await, 0);

    assert!(matches!(
        discard(&pg, project, lawyer, Uuid::new_v4(), None).await,
        Err(ProposalError::NotFound)
    ));
    // Two reviewers discard at once: the later one reports the first decision.
    let mut tx = pg.pool().begin().await.unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE time_entry_proposal SET status='discarded',reviewed_by=$2,reviewed_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(fixture.admin)
    .execute(&mut *tx)
    .await
    .unwrap();
    let (late, ()) = tokio::join!(
        discard(&pg, project, lawyer, id, None),
        release(&pg, (tx, pid))
    );
    assert_eq!(late.unwrap().status, "discarded");
    let reviewer: Uuid =
        sqlx::query_scalar("SELECT reviewed_by FROM time_entry_proposal WHERE id=$1")
            .bind(id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert_eq!(reviewer, fixture.admin);

    // Two reviewers approve at once: both hear the one approval.
    let request = NewProposal {
        request_id: Uuid::new_v4(),
        ..request
    };
    let id = add(&pg, project, lawyer, &request).await.unwrap().id;
    let mut tx = pg.pool().begin().await.unwrap();
    sqlx::query("SELECT id FROM time_entry_proposal WHERE id=$1 FOR UPDATE")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let both_wait = async {
        let waiting = "SELECT count(*) FROM pg_stat_activity \
                       WHERE datname=current_database() AND wait_event_type='Lock'";
        while count(&pg, waiting).await < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tx.commit().await.unwrap();
    };
    let (first, second, ()) = tokio::join!(
        approve(&pg, project, lawyer, id, &approval),
        approve(&pg, project, lawyer, id, &approval),
        both_wait
    );
    for answer in [first, second] {
        assert_eq!(answer.unwrap().status, "approved");
    }
    assert_eq!(count(&pg, "SELECT count(*) FROM time_entry").await, 1);
    pg.pool().close().await;
}

#[test]
fn an_inbox_thread_names_how_each_message_is_filed() {
    use crate::communications::filing::State;
    let labels = [State::Filed, State::Unfiled, State::Duplicate].map(State::label);
    assert_eq!(labels, ["On file", "Not yet filed", "Duplicate filing"]);
}

#[tokio::test]
async fn a_firm_or_brand_the_database_will_not_write_is_reported_as_a_database_error() {
    use crate::brands::{self, BrandEdit, BrandError, NewBrand};
    use crate::firms::{self, FirmError, NewFirm};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, dri) = crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
        let project =
            crate::test_support::seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        let person = NewPerson::with_role("Sample Admin", "sample@example.com", Role::Admin);
        let person = persons::create(&db, &person).await.unwrap().id;
        let brand = |key: &str| NewBrand {
            name: "Sample Brand".into(),
            key: key.into(),
            firm_id: Some(firm),
            primary_color: None,
            accent_color: None,
            typeface: None,
        };
        let kept = brands::create(&db, Role::Admin, Some(dri), &brand("sample-kept"))
            .await
            .unwrap();
        for table in ["firm", "brand", "person_firm_role"] {
            crate::test_support::refuse_writes(&pg, table).await;
        }
        let new_firm = NewFirm {
            name: "Sample Firm".into(),
            status: "active".into(),
            entity_id: project.entity_id,
            admin_dri_person_id: person,
        };
        assert!(matches!(
            firms::create(&db, &new_firm).await,
            Err(FirmError::Postgres(_) | FirmError::PostgresSql(_))
        ));
        assert!(matches!(
            firms::grant_membership(&db, Role::Owner, None, person, firm).await,
            Err(FirmError::Postgres(_))
        ));
        assert!(matches!(
            brands::create(&db, Role::Admin, Some(dri), &brand("sample-new")).await,
            Err(BrandError::Postgres(_))
        ));
        let renamed = BrandEdit {
            name: Some("Other Brand".into()),
            ..BrandEdit::default()
        };
        assert!(matches!(
            brands::update(&db, Role::Owner, None, kept.id, &renamed).await,
            Err(BrandError::Postgres(_))
        ));
        let now = brands::find_by_id(&db, kept.id).await.unwrap().unwrap();
        assert_eq!(now.name, "Sample Brand");
        assert_eq!(
            count(&pg, "SELECT count(*) FROM firm WHERE name='Sample Firm'").await,
            0
        );
        assert_eq!(
            count(
                &pg,
                "SELECT count(*) FROM brand WHERE brand_key='sample-new'"
            )
            .await,
            0
        );
        let member = firms::membership_for_person(&db, person, firm).await;
        assert!(member.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn contact_and_publishing_records_report_an_unreadable_table() {
    use crate::person_phones::{list_phones, person_ids_for_phone, set_phone, PhoneLabel};
    use crate::social_account_selections as accounts;
    use crate::social_accounts::SocialAccountError;
    use crate::social_oauth_attempts::{begin, SocialOAuthAttemptError};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let person = crate::test_support::dri_person(&db).await;
        let number = "+17025550100";
        set_phone(&db, person, number, PhoneLabel::Mobile, true)
            .await
            .unwrap();
        hide_table(&pg, "person_phone").await;
        assert!(list_phones(&db, person).await.is_err());
        assert!(person_ids_for_phone(&db, number).await.is_err());
        let set = set_phone(&db, person, "+17025550101", PhoneLabel::Work, false).await;
        assert!(set.is_err());
        restore_table(&pg, "person_phone").await;
        assert_eq!(list_phones(&db, person).await.unwrap().len(), 1);

        let brand = "synthetic-absent";
        assert!(accounts::for_brand(&db, brand).await.unwrap().is_empty());
        assert!(crate::notation_clauses::find_by_id(&db, person)
            .await
            .unwrap()
            .is_none());
        for table in ["brand", "notation_clause"] {
            hide_table(&pg, table).await;
        }
        assert!(crate::notation_clauses::find_by_id(&db, person)
            .await
            .is_err());
        assert!(matches!(
            accounts::for_brand(&db, brand).await,
            Err(SocialAccountError::Db(_))
        ));
        let provider = crate::social_accounts::SocialProvider::Facebook;
        assert!(matches!(
            accounts::save(&db, Role::Owner, person, brand, provider, "sample").await,
            Err(SocialAccountError::Db(_))
        ));
        let now = chrono::Utc::now();
        assert!(matches!(
            begin(&db, Role::Owner, person, brand, "facebook", now).await,
            Err(SocialOAuthAttemptError::Db(_))
        ));
        let saved = "SELECT count(*) FROM social_account_selection";
        assert_eq!(count(&pg, saved).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_claim_form_belongs_to_the_plan_that_accepts_it() {
    use crate::legal_plan_claim_forms::{list, register, ApprovedBlank, Error};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
        let input = crate::legal_plans::NewLegalPlan {
            name: "Sample Plan".into(),
            contact: None,
            portal: None,
            acceptance_sla_hours: None,
            turnaround_sla_days: None,
            reporting_requirements: None,
        };
        let plan = crate::legal_plans::create(&pg, firm, &input)
            .await
            .unwrap()
            .id;
        let mapping = serde_json::json!({});
        let blank = ApprovedBlank {
            provider_version: "2026-01",
            sha256: "synthetic",
            pdf: b"synthetic",
            field_mapping: &mapping,
        };
        assert!(matches!(
            register(&pg, firm, plan, &blank).await,
            Err(Error::NotFound)
        ));
        assert!(matches!(list(&pg, firm, plan).await, Err(Error::NotFound)));
        let stored = "SELECT count(*) FROM legal_plan_claim_form";
        assert_eq!(count(&pg, stored).await, 0);
    })
    .await;
}
