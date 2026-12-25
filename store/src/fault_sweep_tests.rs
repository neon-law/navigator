//! Each statement of an accessor fails once, and the accessor says so. A
//! refusal the caller never hears about reads as an empty or finished answer.

use std::future::Future;

use crate::application_store::ApplicationStore;
use crate::faulty_postgres::unreported_failures;
use crate::postgres::PostgresDb;

/// Refuse each statement of `run` in turn. `run` answers whether it reported a
/// refusal; its last, unharmed run must report none.
pub(crate) async fn sweep<Run>(
    pg: &PostgresDb,
    name: &str,
    mut run: impl FnMut(ApplicationStore, PostgresDb) -> Run,
) where
    Run: Future<Output = bool> + 'static,
{
    let unreported = unreported_failures(pg, &mut |db, pg| Box::pin(run(db, pg))).await;
    assert_eq!(unreported, [""; 0], "{name}");
}

use uuid::Uuid;

use crate::faulty_postgres::{refused_after_interleaving, refused_while_unavailable};
use crate::firm_side::tests::matter;
use crate::test_support::with_postgres;

async fn open_store() -> (ApplicationStore, PostgresDb) {
    let pg = PostgresDb::application().await.unwrap();
    (pg.clone().into(), pg)
}

async fn execute(pg: &PostgresDb, sql: impl Into<String>) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.into()))
        .execute(pg.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn an_entity_type_correction_needs_a_type_on_record() {
    use crate::project_references::{
        change, reference, Party, ReferenceChange, ReferenceChangeError, REASON_COUNTERPARTY_ENTITY,
    };
    with_postgres(async {
        let (db, pg) = open_store().await;
        let m = matter(&pg).await;
        let party = Party::entity(crate::postgres::matter::tests::postgres_entity(&pg).await);
        let reason = REASON_COUNTERPARTY_ENTITY;
        reference(&db, m.project_id, party, reason).await.unwrap();
        let correct = async |entity_type: &str| {
            let to = ReferenceChange::CorrectEntityType {
                entity_type: entity_type.into(),
            };
            change(m.project_id, m.admin, party, reason, &to).await
        };
        assert!(matches!(
            correct("Unrecorded Type").await,
            Err(ReferenceChangeError::UnknownEntityType(name)) if name == "Unrecorded Type"
        ));
        execute(
            &pg,
            "INSERT INTO entity_type (name) VALUES ('Synthetic Corrected Type')",
        )
        .await;
        let direct = pg.clone();
        sweep(&pg, "entity type", move |_, _| {
            let direct = direct.clone();
            async move {
                execute(
                    &direct,
                    format!(
                        "UPDATE entity SET entity_type_id=(SELECT id FROM entity_type \
                         WHERE name<>'Synthetic Corrected Type' LIMIT 1) WHERE id='{}'",
                        party.id
                    ),
                )
                .await;
                let to = ReferenceChange::CorrectEntityType {
                    entity_type: "Synthetic Corrected Type".into(),
                };
                change(m.project_id, m.admin, party, reason, &to)
                    .await
                    .is_err()
            }
        })
        .await;
        assert!(!correct("Synthetic Corrected Type").await.unwrap());
    })
    .await;
}

/// The Drive folder sits in another slot when a bind starts, and moves to the
/// bind's own slot before the bind reads what is there.
#[tokio::test]
async fn a_lost_folder_bind_converges_only_on_its_own_binding() {
    use crate::project_folders::{bind, ProjectFolderError, ProjectFolderSlot};
    with_postgres(async {
        let (_, pg) = open_store().await;
        let project = matter(&pg).await.project_id;
        let submissions = ProjectFolderSlot::ClientSubmissions;
        for (moved, converges) in [("sample-drive", true), ("other-drive", false)] {
            execute(&pg, "DELETE FROM project_folder").await;
            bind(
                &pg,
                project,
                ProjectFolderSlot::Root,
                "sample-drive",
                None,
                None,
            )
            .await
            .unwrap();
            let sql = format!(
                "DELETE FROM project_folder; INSERT INTO project_folder \
                 (id,project_id,slot,drive_folder_id,inserted_at) \
                 VALUES ('{}','{project}','{}','{moved}',now())",
                Uuid::now_v7(),
                submissions.key(),
            );
            let refused = refused_after_interleaving(
                &pg,
                "FROM project_folder WHERE project_id=$1 AND slot=$2",
                &sql,
                &mut |_, pg| {
                    Box::pin(async move {
                        let bound = bind(&pg, project, submissions, "sample-drive", None, None);
                        match bound.await {
                            Ok(folder) => {
                                assert_eq!(folder.drive_folder_id, "sample-drive");
                                false
                            }
                            Err(error) => matches!(error, ProjectFolderError::BindingConflict),
                        }
                    })
                },
            )
            .await;
            assert_eq!(refused, !converges, "{moved}");
        }
    })
    .await;
}

#[tokio::test]
async fn staged_time_entered_during_a_failure_or_another_review_stays_pending() {
    use crate::billing_annotations::{billable_rate, enter, review_group, stage, Annotation};
    use crate::time_entries::TimeEntryError;
    with_postgres(async {
        let (_, pg) = open_store().await;
        let m = matter(&pg).await;
        let (project, lawyer) = (m.project_id, m.lawyer);
        let today = chrono::Utc::now().date_naive();
        let mut ids = Vec::new();
        for letter in ["k", "l"] {
            let annotation = Annotation {
                id: Uuid::new_v4(),
                change_id: letter.repeat(32),
                commit_id: "a".repeat(40),
                tenths: 2,
                performed_on: today,
            };
            stage(&pg, project, lawyer, &annotation).await.unwrap();
            ids.push(annotation.id);
        }
        // Without an hourly rate the time waits for a lawyer; a failed read
        // is an error, except the rate's own, which also leaves it waiting.
        let id = ids[0];
        let unreported = unreported_failures(&pg, &mut |_, pg| {
            Box::pin(async move {
                let entered = enter(&pg, project, lawyer, id, Some("Synthetic work")).await;
                entered.map_or(true, |entered| {
                    assert!(!entered);
                    false
                })
            })
        })
        .await;
        for sql in &unreported {
            let rate = ["contingency", "attorney_rate"];
            assert!(rate.iter().any(|table| sql.contains(table)), "{sql}");
        }
        let refused = refused_after_interleaving(
            &pg,
            "FOR UPDATE",
            &format!(
                "UPDATE billing_annotation SET reviewed_by='{lawyer}',reviewed_at=now(),\
                 review_note='Sample' WHERE id='{id}'"
            ),
            &mut |_, pg| {
                let ids = ids.clone();
                Box::pin(async move {
                    let group = review_group(&pg, project, lawyer, &ids, "Sample", false).await;
                    matches!(group, Err(TimeEntryError::Conflict))
                })
            },
        )
        .await;
        assert!(refused);

        // A contingency agreement that names no hourly fee bills no hours.
        let agreement = crate::contingency_terms::tests::database::fee_agreement_row(&pg, &m).await;
        let term = crate::contingency_terms::NewContingencyTerm {
            effective_on: today,
            tiers: vec![crate::contingency_terms::ContingencyTier {
                stage_definition_id: m.intake,
                fee_bps: 3_000,
            }],
            costs_deducted: crate::contingency_terms::CostsDeducted::AfterFee,
            rate_cents_per_hour: None,
            fee_agreement_notation_id: agreement,
        };
        crate::contingency_terms::record(&pg, project, lawyer, &term)
            .await
            .unwrap();
        assert!(matches!(
            billable_rate(&pg, project, lawyer, today).await,
            Err(TimeEntryError::Invalid(
                "contingency agreement has no hourly fee"
            ))
        ));
    })
    .await;
}

#[tokio::test]
async fn a_brand_write_refused_or_overtaken_names_the_reason() {
    use crate::brands::{BrandError, NewBrand};
    use crate::firms::{CarriedProjects, FirmError};
    use crate::persons::Role;
    use crate::postgres::tenancy;
    with_postgres(async {
        let (_, pg) = open_store().await;
        let m = matter(&pg).await;
        let firm: Uuid = sqlx::query_scalar("SELECT id FROM firm")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        execute(
            &pg,
            format!(
                "INSERT INTO person_firm_role (person_id,firm_id,membership,is_dri) \
                 VALUES ('{}','{firm}','admin',true)",
                m.admin
            ),
        )
        .await;
        let input = |name: &str, key: &str| NewBrand {
            name: name.into(),
            key: key.into(),
            firm_id: Some(firm),
            primary_color: None,
            accent_color: None,
            typeface: None,
        };
        // A Firm with no Entity on record still opens a Brand.
        let create = async |input: &NewBrand| {
            tenancy::create_brand_on(&pg, Role::Admin, m.admin, input).await
        };
        let brand = create(&input("Sample", "sample-brand")).await.unwrap();
        assert_eq!(brand.legal_entity, None);
        assert!(matches!(
            create(&input("Sample", "sample-two")).await,
            Err(BrandError::DuplicateName)
        ));
        assert!(matches!(
            create(&input("Sample Two", "sample-brand")).await,
            Err(BrandError::DuplicateKey)
        ));

        // The Brand leaves the Firm while its Admin changes the defaults.
        let refused = refused_after_interleaving(
            &pg,
            "UPDATE brand SET publication_default_time",
            "UPDATE brand SET firm_id=NULL",
            &mut |_, _| {
                Box::pin(async move {
                    let changed = tenancy::set_brand_publication_defaults(
                        Role::Admin,
                        Some(m.admin),
                        brand.id,
                        None,
                    );
                    matches!(changed.await, Err(BrandError::NotAuthorized))
                })
            },
        )
        .await;
        assert!(refused);

        // An unseated Brand takes a seat at its new Firm, or says why not.
        execute(&pg, "UPDATE brand SET firm_id=NULL").await;
        let direct = pg.clone();
        sweep(&pg, "Brand move", move |_, _| {
            let direct = direct.clone();
            async move {
                execute(&direct, "DELETE FROM firm_brand").await;
                tenancy::move_brand_carrying("sample-brand", firm, CarriedProjects::Every)
                    .await
                    .is_err()
            }
        })
        .await;
        let other = matter(&pg).await;
        let target: Uuid = sqlx::query_scalar("SELECT firm_id FROM project WHERE id=$1")
            .bind(other.project_id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
        execute(
            &pg,
            "CREATE TABLE sample_pin (firm_id UUID, brand_key TEXT, \
             FOREIGN KEY (firm_id, brand_key) REFERENCES firm_brand(firm_id, brand_key)); \
             INSERT INTO sample_pin SELECT firm_id, brand_key FROM firm_brand",
        )
        .await;
        let pinned = tenancy::move_brand_carrying("sample-brand", target, CarriedProjects::Every);
        assert!(matches!(pinned.await, Err(FirmError::BrandHasProjects)));

        // An Admin who is no one in particular reads only the system Brands.
        let seen = tenancy::visible_brands_for_actor(Role::Admin, None).await;
        assert!(seen.unwrap().iter().all(|brand| brand.firm_id.is_none()));
    })
    .await;
}

#[tokio::test]
async fn a_person_changed_or_refused_midway_is_never_reported_as_saved() {
    use crate::person_merge::merge;
    use crate::persons::{self, PersonEdit, Role};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let m = matter(&pg).await;
        sweep(&pg, "new Person", |db, _| async move {
            let email = format!("{}@example.test", Uuid::new_v4().simple());
            let person = persons::NewPerson::with_role("Synthetic", email, Role::Client);
            persons::create(&db, &person).await.is_err()
        })
        .await;
        let person = persons::NewPerson::with_role("Gone", "gone@example.test", Role::Client);
        let gone = persons::create(&db, &person).await.unwrap().id;
        let edit = || PersonEdit {
            name: Some("Synthetic Renamed".into()),
            ..PersonEdit::default()
        };
        let missing = crate::postgres::people::edit(&pg, &db, Uuid::new_v4(), &edit()).await;
        assert!(missing.unwrap().is_none());

        // A role this build does not know, written midway, keeps both rows.
        let refused = refused_after_interleaving(
            &pg,
            "SELECT id,role,email::text FROM person",
            &format!(
                "UPDATE person SET role='sample-role' WHERE id='{}'",
                m.client
            ),
            &mut |db, _| {
                Box::pin(async move {
                    let merged = merge(&db, m.client, gone).await.unwrap_err();
                    merged.to_string().contains("invalid role")
                })
            },
        )
        .await;
        assert!(refused);
        assert!(persons::find_by_id(&db, gone).await.unwrap().is_some());
    })
    .await;
}

#[tokio::test]
async fn a_matter_record_write_that_changes_nothing_reads_the_row_back() {
    use crate::postgres::matter;
    use crate::project_modules::{enable, Module, ProjectModule};
    use serde_json::json;
    with_postgres(async {
        let (db, pg) = open_store().await;
        let m = crate::firm_side::tests::matter(&pg).await;
        let module = Module::ALL[0];
        let unknown = enable(&db, Uuid::new_v4(), module, None).await;
        assert!(unknown.is_err());
        let saved = enable(&db, m.project_id, module, Some(m.lawyer))
            .await
            .unwrap();
        let read = matter::update::<ProjectModule>(
            &pg,
            "project_module",
            json!({"id": saved.id}),
            json!({}),
        )
        .await
        .unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].id, saved.id);
        // A filter that is not an object names no condition.
        let all = matter::update::<ProjectModule>(&pg, "project_module", json!(null), json!(null));
        assert_eq!(all.await.unwrap().len(), 1);
        sweep(&pg, "module switch", move |db, _| async move {
            enable(&db, m.project_id, module, Some(m.lawyer))
                .await
                .is_err()
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn deadline_clocks_and_catalog_records_report_an_unreadable_store() {
    use crate::deadline_clocks::DeadlineClocks;
    use crate::notation_packages::{self, NewNotationPackage};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let matter = crate::deadline_calendar::fault_tests::Matter::open().await;
        let project = crate::projects::find_by_id(&db, matter.project)
            .await
            .unwrap()
            .unwrap();
        let deadline = matter.deadline("Status call", "call").await;
        let rows = vec![deadline];
        let (read, again) = (project.clone(), rows.clone());
        sweep(&pg, "deadline clocks", move |db, _| {
            let (project, rows) = (read.clone(), again.clone());
            async move {
                DeadlineClocks::for_matter(&db, &project, &rows)
                    .await
                    .is_err()
            }
        })
        .await;
        let unavailable = refused_while_unavailable(
            &pg,
            Box::pin(async {
                let calendar = chrono_tz::America::New_York;
                DeadlineClocks::for_project(&db, &project, calendar, &rows)
                    .await
                    .is_err()
            }),
        );
        assert!(unavailable.await);

        sweep(&pg, "notation package", |db, _| async move {
            let code = format!("sample-{}", Uuid::new_v4().simple());
            let package = NewNotationPackage::new(code, "Sample package", "simple", 0);
            let Ok(created) = notation_packages::create(&db, &package).await else {
                return true;
            };
            let found = notation_packages::find_by_code(&db, &package.code).await;
            let templates = notation_packages::templates(&db, created.id).await;
            match (found, templates) {
                (Ok(found), Ok(templates)) => {
                    assert_eq!(found.unwrap().id, created.id);
                    assert!(templates.is_empty());
                    false
                }
                _ => true,
            }
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn an_address_without_its_party_is_a_new_row_and_never_a_match() {
    use crate::addresses::{find_or_create_for_entity, find_or_create_for_person, NewAddress};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let m = matter(&pg).await;
        let entity = crate::postgres::matter::tests::postgres_entity(&pg).await;
        let address = |person_id, entity_id| NewAddress {
            person_id,
            entity_id,
            line1: "1 Sample Street".into(),
            line2: None,
            city: "Las Vegas".into(),
            region: "NV".into(),
            postal_code: "89101".into(),
            country: "US".into(),
        };
        let of_person = address(Some(m.client), None);
        let of_entity = address(None, Some(entity));
        for _ in 0..2 {
            let (saved, created) = find_or_create_for_entity(&db, &of_person).await.unwrap();
            assert!(created);
            assert_eq!(saved.person_id, Some(m.client));
            let (saved, created) = find_or_create_for_person(&db, &of_entity).await.unwrap();
            assert!(created);
            assert_eq!(saved.entity_id, Some(entity));
        }
    })
    .await;
}

#[tokio::test]
async fn a_notation_keeps_its_frozen_signers_and_a_missing_one_is_named() {
    use crate::notations::{self, NotationError};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let id = crate::test_support::seed_notation(&db).await;
        let person = Uuid::new_v4();
        let snapshot = serde_json::json!({
            "client_dri": {"person_id": person, "fields": {"name": "Synthetic Client"}},
            "entity_role_signers": [{
                "role": "manager", "entity_state": "entity", "entity_id": person,
                "entity_name": "Synthetic Entity", "person_id": person,
                "name": "Synthetic Client", "email": "client@example.test",
            }],
        });
        sqlx::query("UPDATE notation SET questionnaire_snapshot=$2 WHERE id=$1")
            .bind(id)
            .bind(snapshot)
            .execute(pg.pool())
            .await
            .unwrap();
        let notation = notations::find_by_id(&db, id).await.unwrap().unwrap();
        let client = notation.client_dri().unwrap().unwrap();
        assert_eq!(client.person_id, person);
        assert_eq!(client.fields["name"], "Synthetic Client");
        let signers = notation.entity_role_signers().unwrap();
        assert_eq!(signers.len(), 1);
        assert_eq!(signers[0].role, "manager");

        let missing = Uuid::new_v4();
        assert!(matches!(
            notations::record_render(&db, missing, None, None).await,
            Err(NotationError::NotFound(id)) if id == missing
        ));
    })
    .await;
}

#[tokio::test]
async fn a_rename_reports_a_store_that_fails_before_or_after_the_code_changes() {
    with_postgres(async {
        let (db, pg) = open_store().await;
        let project =
            crate::test_support::seed_project_on_firm(&db, None, "Synthetic rename").await;
        let direct = pg.clone();
        // Each attempt starts from the first code, which only a rename may change.
        execute(
            &pg,
            "ALTER TABLE project DISABLE TRIGGER USER; \
             ALTER TABLE project_code_rename DISABLE TRIGGER USER",
        )
        .await;
        sweep(&pg, "Project code", move |db, _| {
            let (direct, code) = (direct.clone(), project.code.clone());
            async move {
                execute(
                    &direct,
                    format!(
                        "DELETE FROM project_code_rename; UPDATE project SET code='{code}' \
                         WHERE id='{}'",
                        project.id
                    ),
                )
                .await;
                crate::project_code_rename::rename_project_code(
                    &db,
                    project.id,
                    "synthetic-renamed",
                )
                .await
                .is_err()
            }
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn a_legacy_phone_that_is_not_a_number_stays_where_it_is() {
    with_postgres(async {
        let (db, pg) = open_store().await;
        let client = matter(&pg).await.client;
        execute(
            &pg,
            format!("UPDATE person SET phone='ask the front desk' WHERE id='{client}'"),
        )
        .await;
        let lifted = crate::person_phones::seed_from_legacy_phone(&db, client).await;
        assert!(lifted.unwrap().is_none());
        let phones = crate::person_phones::list_phones_on(&pg, client).await;
        assert!(phones.unwrap().is_empty());
        let person = crate::persons::find_by_id(&db, client).await.unwrap();
        assert_eq!(person.unwrap().phone.as_deref(), Some("ask the front desk"));
    })
    .await;
}

#[tokio::test]
async fn an_edge_that_names_no_known_record_is_skipped_and_a_failed_read_is_an_error() {
    use crate::relationships::{self, Endpoint, RelationshipError};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let client = matter(&pg).await.client;
        let entity = crate::postgres::matter::tests::postgres_entity(&pg).await;
        let edge = |id: &str, to: &str, confidence: i64| {
            format!(
                "INSERT INTO relationship (id,confidence_pct,inserted_at,updated_at,kind,\
                 source_kind,source_id,\"in\",\"out\") VALUES ('{id}',{confidence},now(),now(),\
                 'sample','manual',to_jsonb('{client}'::text),\
                 '{{\"tb\":\"person\",\"id\":{{\"Uuid\":\"{client}\"}}}}',\
                 '{{\"tb\":\"{to}\",\"id\":{{\"Uuid\":\"{entity}\"}}}}')"
            )
        };
        execute(&pg, edge("known", "entity", 80)).await;
        execute(&pg, edge("unknown", "project", 80)).await;
        let edges = relationships::all(&db).await.unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!((edges[0].from_id, edges[0].to_id), (client, entity));
        assert_eq!(edges[0].source_id, Some(client));
        execute(&pg, edge("overflow", "entity", i64::MAX)).await;
        assert!(matches!(
            relationships::all(&db).await,
            Err(RelationshipError::Invalid(reason)) if reason.contains("confidence_pct")
        ));
        for (endpoint, id) in [(Endpoint::Person, client), (Endpoint::Entity, entity)] {
            sweep(&pg, "endpoint name", move |db, _| async move {
                let name = relationships::endpoint_name(&db, endpoint, id).await;
                name.map_or(true, |name| {
                    assert!(name.is_some());
                    false
                })
            })
            .await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_clause_removed_while_it_moves_stays_where_the_other_writer_left_it() {
    with_postgres(async {
        let (db, pg) = open_store().await;
        let notation = crate::test_support::seed_notation(&db).await;
        let clause = crate::notation_clauses::append(&db, notation, "Synthetic clause", None)
            .await
            .unwrap();
        let missing = crate::notation_clauses::move_clause(&db, Uuid::new_v4(), true).await;
        assert!(!missing.unwrap());
        assert!(
            !refused_after_interleaving(
                &pg,
                "pg_advisory_xact_lock(1312902737",
                "DELETE FROM notation_clause",
                &mut |db, _| {
                    Box::pin(async move {
                        crate::notation_clauses::move_clause(&db, clause, true)
                            .await
                            .unwrap()
                    })
                },
            )
            .await
        );
    })
    .await;
}

#[tokio::test]
async fn records_no_one_has_filed_yet_read_as_absent_or_refused() {
    use crate::notation_machine_state::operations::{self, admit, OperationError};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let nowhere = Uuid::new_v4();
        let admit = |fingerprint| admit(&pg, Uuid::new_v4(), nowhere, fingerprint);
        // PostgreSQL text holds no NUL byte.
        let refused = admit("a\0").await;
        assert!(matches!(refused, Err(OperationError::Database(_))));
        admit("a").await.unwrap();
        assert!(matches!(admit("a").await, Err(OperationError::Busy)));
        let voice = crate::brand_phone_numbers::unique_voice_number(&pg, "sample-brand").await;
        assert!(voice.unwrap().is_none());
        crate::test_support::seed_firm_with_new_brand(&db, "sample-voice").await;
        let number = crate::brand_phone_numbers::NewBrandPhoneNumber {
            number_e164: "+15555550100".into(),
            brand_key: "sample-voice".into(),
            twilio_account_sid: "AC00000000000000000000000000000000".into(),
            auth_token_secret_ref: Uuid::from_u128(1),
            channel_kinds: crate::brand_phone_numbers::ChannelKinds::Voice,
        };
        crate::brand_phone_numbers::put(&pg, &number).await.unwrap();
        let voice = crate::brand_phone_numbers::unique_voice_number(&pg, "sample-voice").await;
        assert_eq!(voice.unwrap().unwrap().number_e164, number.number_e164);

        // A started operation answers its retry with the recorded outcome.
        let operation = Uuid::new_v4();
        let retry = || operations::admit(&pg, operation, operation, "a");
        let started = operations::Admission::Pending { started: true };
        retry().await.unwrap();
        operations::mark_started(&pg, operation).await.unwrap();
        assert_eq!(retry().await.unwrap(), started);
        let outcome = serde_json::json!({"state": "END"});
        operations::complete(&pg, operation, &outcome)
            .await
            .unwrap();
        assert_eq!(
            retry().await.unwrap(),
            operations::Admission::Completed(outcome)
        );

        let person = matter(&pg).await.lawyer;
        let mint = async |project| {
            let ends = chrono::Utc::now() + chrono::Duration::hours(1);
            let scope = crate::git_access_tokens::SCOPE_WRITE;
            crate::git_access_tokens::mint(&db, person, Some(project), scope, "sample", ends).await
        };
        assert!(mint(nowhere).await.is_err());
        let project = crate::test_support::seed_project_on_firm(&db, None, "Sample").await;
        assert_eq!(mint(project.id).await.unwrap().project_id, Some(project.id));
    })
    .await;
}

#[tokio::test]
async fn a_change_to_a_record_nobody_holds_changes_nothing() {
    use crate::project_modules::{enable, Module, ModuleError};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let m = matter(&pg).await;
        let missing = Uuid::now_v7();
        let renamed = crate::persons::PersonEdit {
            name: Some("Sample Person".into()),
            ..Default::default()
        };
        let edited = crate::persons::edit(&db, missing, &renamed).await;
        assert!(edited.unwrap().is_none());

        let refused = enable(&db, missing, Module::CapTable, Some(m.admin)).await;
        assert!(matches!(refused, Err(ModuleError::Project(_))));

        let now = chrono::Utc::now();
        let read = crate::communications::client_update::read;
        assert!(read(missing, now).await.unwrap().is_none());
        assert!(read(m.project_id, now).await.unwrap().is_some());
    })
    .await;
}

/// A patch names registered columns, never the identity, and an empty patch reads.
#[tokio::test]
async fn a_record_patch_writes_only_the_columns_it_names() {
    use crate::postgres::matter::{update, MatterAuthorityError};
    use serde_json::{json, Value};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let m = matter(&pg).await;
        let module = crate::project_modules::Module::CapTable;
        let saved = crate::project_modules::enable(&db, m.project_id, module, Some(m.lawyer))
            .await
            .unwrap();
        let patch =
            |table, id: Uuid, changes| update::<Value>(&pg, table, json!({ "id": id }), changes);
        let read = patch("project_module", saved.id, json!({})).await.unwrap();
        assert_eq!(read[0]["project_id"], json!(m.project_id));
        let absent = patch("playbook", saved.id, json!({"positions": []})).await;
        assert!(absent.unwrap().is_empty());
        for column in ["id", "unregistered"] {
            let refused = patch("project_module", saved.id, json!({ column: "x" })).await;
            assert!(matches!(
                refused,
                Err(MatterAuthorityError::Unregistered { .. })
            ));
        }
    })
    .await;
}

/// PostgreSQL text holds no NUL byte, so the database itself refuses each name.
#[tokio::test]
async fn a_name_the_database_cannot_hold_is_a_database_error() {
    use crate::persons::{NewPerson, PersonEdit, Role};
    use crate::templates::{Scope, TemplateError, Version};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let person = NewPerson::with_role("Sample\0", "sample.nul@example.test", Role::Client);
        let refused = crate::persons::create(&db, &person).await.unwrap_err();
        assert!(refused.to_string().contains("database"), "{refused}");
        let m = matter(&pg).await;
        let renamed = PersonEdit {
            name: Some("Sample\0".into()),
            ..PersonEdit::default()
        };
        assert!(crate::persons::edit(&db, m.client, &renamed).await.is_err());
        let kept = crate::persons::find_by_id(&db, m.client).await.unwrap();
        assert!(!kept.unwrap().name.contains('\0'));

        let version = Version {
            title: "Sample\0".into(),
            respondent_type: "person".into(),
            asset_id: None,
            form_code: None,
            kind: None,
            source_commit_sha: None,
        };
        let refused =
            crate::postgres::templates::save_version(&pg, Scope::Shared, "sample", &version, None)
                .await;
        assert!(refused.is_err());
        assert!(!matches!(refused, Err(TemplateError::CurrentVersionTaken)));
    })
    .await;
}

/// A signature belongs to a Person on file, and only that Person saves it.
#[tokio::test]
async fn a_signature_for_nobody_on_file_is_refused() {
    use crate::mail_signatures::{for_person, save_for_actor, MailSignatureError};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let lawyer = matter(&pg).await.lawyer;
        let fields = crate::mail_signatures::MailSignatureFields {
            body: "Sample Lawyer".into(),
        };
        let nobody = Uuid::now_v7();
        for (actor, subject) in [(nobody, nobody), (nobody, lawyer)] {
            let refused = save_for_actor(&db, &pg, actor, subject, &fields).await;
            assert!(matches!(refused, Err(MailSignatureError::NotFound)));
        }
        let saved = save_for_actor(&db, &pg, lawyer, lawyer, &fields).await;
        assert_eq!(saved.unwrap().body, "Sample Lawyer");
        assert!(for_person(&db, &pg, nobody).await.is_ok());
    })
    .await;
}
