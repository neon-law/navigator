//! The boot seed on a database that is empty, incomplete, drifted, or refusing
//! writes: each step names what is missing, writes nothing it cannot finish,
//! and restores the fixture on the next pass.

use std::fmt::Write as _;

use super::*;
use crate::application_store::ApplicationStore;
use crate::persons::{NewPerson, Role};
use crate::postgres::PostgresDb;
use crate::test_support::{refuse_writes, with_native_application_fixture, with_postgres};

/// The estate matter's Brand, as the seed itself names it.
const ESTATE_BRAND: &str = SAMPLE_MATTERS[2].brand;

fn memory_storage() -> std::sync::Arc<dyn cloud::StorageService> {
    std::sync::Arc::new(crate::test_support::MemoryStorage::default())
}

async fn count(pg: &PostgresDb, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pg.pool()).await.unwrap()
}

async fn execute(pg: &PostgresDb, sql: &'static str) {
    sqlx::raw_sql(sql).execute(pg.pool()).await.unwrap();
}

fn refusal<T>(result: anyhow::Result<T>) -> String {
    format!("{:#}", result.err().expect("the step must refuse"))
}

fn actor(role: Role) -> ReconcileActor<'static> {
    ReconcileActor {
        bootstrap_owner_email: None,
        actor_role: role,
        may_change_roles: role == Role::Owner,
        project_scope: None,
        dry_run: false,
        actor_person_id: None,
    }
}

#[tokio::test]
async fn canonical_steps_name_the_prerequisite_they_are_missing() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let mut report = SeedReport::default();
        let entities = canonical::ENTITY;

        let error = refusal(seed_entities(&db, entities, "Entity.yaml", &mut report).await);
        assert!(error.contains("unknown entity_type"));
        let error = refusal(seed_firm_ein(&db).await);
        assert!(error.contains("firm Entity anchor missing"));
        let error = refusal(seed_neon_law_firm(&db, &mut report, None).await);
        assert!(error.contains(SIMULATED_ENTITY_TYPE));
        let error = refusal(
            seed_role_matrix_sample(
                &db,
                &memory_storage(),
                &mut report,
                None,
                DEFAULT_BOOTSTRAP_OWNER_EMAIL,
            )
            .await,
        );
        assert!(error.contains("`Nevada` must be seeded first"));
        for error in [
            refusal(ensure_practice_firm(&db).await),
            refusal(seed_firm_memberships(&db, SeedMembers::Seeded).await),
            refusal(seed_e2e_bot_intake_access(&db).await),
            refusal(seed_project_firm_ownership(&db).await),
        ] {
            assert!(error.contains(FIRM_ENTITY_NAME));
        }

        seed_entity_types(&db, &mut report).await.unwrap();
        let error = refusal(seed_entities(&db, entities, "Entity.yaml", &mut report).await);
        assert!(error.contains("unknown jurisdiction"));
        let error = refusal(seed_neon_law_firm(&db, &mut report, None).await);
        assert!(error.contains("Global Jurisdiction"));
        assert_eq!(count(&pg, "SELECT count(*) FROM entity").await, 0);

        seed_jurisdictions(&db, &mut report).await.unwrap();
        let error = refusal(
            seed_role_matrix_sample(
                &db,
                &memory_storage(),
                &mut report,
                None,
                DEFAULT_BOOTSTRAP_OWNER_EMAIL,
            )
            .await,
        );
        assert!(error.contains("sample Brand has no Firm"));
        assert_eq!(count(&pg, "SELECT count(*) FROM project").await, 0);

        seed_entities(&db, entities, "Entity.yaml", &mut report)
            .await
            .unwrap();
        let error = refusal(ensure_practice_firm(&db).await);
        assert!(error.contains(INITIAL_ADMIN_DRI_EMAIL));
        // The steps that hang off the practice wait for its Firm.
        seed_firm_memberships(&db, SeedMembers::Everyone)
            .await
            .unwrap();
        seed_e2e_bot_intake_access(&db).await.unwrap();
        seed_project_firm_ownership(&db).await.unwrap();
        assert_eq!(count(&pg, "SELECT count(*) FROM firm").await, 0);
        assert_eq!(count(&pg, "SELECT count(*) FROM person_firm_role").await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_sample_matter_needs_its_client_entity_type() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let mut report = SeedReport::default();
        seed_jurisdictions(&db, &mut report).await.unwrap();
        let error = refusal(
            seed_role_matrix_sample(
                &db,
                &memory_storage(),
                &mut report,
                None,
                DEFAULT_BOOTSTRAP_OWNER_EMAIL,
            )
            .await,
        );
        assert!(error.contains("entity_type `Human` must be seeded first"));
        assert_eq!(count(&pg, "SELECT count(*) FROM project").await, 0);
    })
    .await;
}

/// A record whose subject is absent waits for a later boot instead of failing
/// this one.
#[tokio::test]
async fn records_whose_subject_is_absent_are_left_for_a_later_boot() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let mut report = SeedReport::default();

        seed_user_roles(&db, canonical::USER, &mut report)
            .await
            .unwrap();
        seed_credentials(&db, &mut report).await.unwrap();
        seed_addresses(&db, BrandSeed::Neon, &mut report)
            .await
            .unwrap();
        seed_letters(&db, &mut report).await.unwrap();
        seed_answers(&db, &mut report).await.unwrap();
        seed_fixture_intake_access(&db).await.unwrap();
        seed_sample_invoices(&db).await.unwrap();
        align_canonical_brand_seats(&db, |_| Uuid::now_v7())
            .await
            .unwrap();
        assert_eq!(report.persons_updated, 0);

        // With people but no Jurisdiction, and Questions but no people.
        seed_questions(&db, canonical::QUESTION, &mut report)
            .await
            .unwrap();
        seed_answers(&db, &mut report).await.unwrap();
        seed_persons(&db, &mut report).await.unwrap();
        seed_credentials(&db, &mut report).await.unwrap();
        assert_eq!(report.credentials_inserted, 0);
        assert_eq!(report.addresses_inserted, 0);
        assert_eq!(report.letters_inserted, 0);
        assert_eq!(report.answers_inserted, 0);
        for table in [
            "SELECT count(*) FROM credential",
            "SELECT count(*) FROM address",
            "SELECT count(*) FROM letter",
            "SELECT count(*) FROM answer",
            "SELECT count(*) FROM matter_invoice",
        ] {
            assert_eq!(count(&pg, table).await, 0);
        }

        // The next boot, with the subjects in place, writes them.
        seed_jurisdictions(&db, &mut report).await.unwrap();
        seed_credentials(&db, &mut report).await.unwrap();
        seed_answers(&db, &mut report).await.unwrap();
        assert!(report.credentials_inserted > 0);
        assert!(report.answers_inserted > 0);
    })
    .await;
}

#[tokio::test]
async fn intake_grants_wait_for_their_person_and_surface_a_refused_write() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        seed_canonical(&db, &memory_storage()).await.unwrap();
        // The canonical seed holds no fixture Lawyer.
        seed_fixture_intake_access(&db).await.unwrap();
        let granted = "SELECT count(*) FROM person_firm_role WHERE intake_access";
        assert_eq!(count(&pg, granted).await, 1);

        let firm = crate::firms::firm_id_for_brand_key(&db, NEON_LAW_BRAND).await.unwrap().unwrap();
        let lawyer = NewPerson::with_role("Sample Lawyer", "lawyer@neonlaw.com", Role::Lawyer);
        let lawyer = crate::persons::create(&db, &lawyer).await.unwrap();
        // A Lawyer outside the Firm gets no grant, and the seed goes on.
        seed_fixture_intake_access(&db).await.unwrap();
        assert_eq!(count(&pg, granted).await, 1);
        crate::firms::ensure_membership(
            &db,
            &crate::firms::NewPersonFirmRole {
                person_id: lawyer.id,
                firm_id: firm,
                membership: crate::firms::FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        execute(&pg, "UPDATE person_firm_role SET intake_access=false").await;
        refuse_writes(&pg, "person_firm_role").await;
        assert!(seed_fixture_intake_access(&db).await.is_err());
        assert!(seed_e2e_bot_intake_access(&db).await.is_err());
        assert_eq!(count(&pg, granted).await, 0);
        crate::test_support::accept_writes(&pg, "person_firm_role").await;
        seed_fixture_intake_access(&db).await.unwrap();
        assert_eq!(count(&pg, granted).await, 1);

        execute(
            &pg,
            "UPDATE person SET email='former-bot@example.com' WHERE email='jev-e2e-bot@neonlaw.com'",
        )
        .await;
        // The seed finds a Person by any mailbox they hold, so the bot is
        // absent only once its claim on the seeded address is gone too.
        execute(&pg, "DELETE FROM person_mailbox WHERE id='jev-e2e-bot@neonlaw.com'").await;
        seed_e2e_bot_intake_access(&db).await.unwrap();
        assert_eq!(count(&pg, granted).await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_refused_write_fails_the_canonical_step_that_needed_it() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let mut report = SeedReport::default();
        refuse_writes(&pg, "jurisdiction").await;
        assert!(seed_jurisdictions(&db, &mut report).await.is_err());
        assert_eq!(report.jurisdictions_inserted, 0);
        crate::test_support::accept_writes(&pg, "jurisdiction").await;
        seed_jurisdictions(&db, &mut report).await.unwrap();
        seed_entity_types(&db, &mut report).await.unwrap();

        refuse_writes(&pg, "entity").await;
        let step = seed_entities(&db, canonical::ENTITY, "Entity.yaml", &mut report).await;
        assert!(step.is_err());
        assert_eq!(count(&pg, "SELECT count(*) FROM entity").await, 0);
        crate::test_support::accept_writes(&pg, "entity").await;
        seed_entities(&db, canonical::ENTITY, "Entity.yaml", &mut report)
            .await
            .unwrap();

        seed_persons(&db, &mut report).await.unwrap();
        seed_user_roles(&db, canonical::USER, &mut report)
            .await
            .unwrap();
        refuse_writes(&pg, "firm").await;
        assert!(ensure_practice_firm(&db).await.is_err());
        assert_eq!(count(&pg, "SELECT count(*) FROM firm").await, 0);
        crate::test_support::accept_writes(&pg, "firm").await;
        let firm = ensure_practice_firm(&db).await.unwrap();
        assert!(seed_portal_theme(&db, &firm, PRACTICE_PORTAL_THEME)
            .await
            .is_ok());

        seed_brands(&db, |_| firm.id).await.unwrap();
        refuse_writes(&pg, "firm").await;
        assert!(seed_portal_theme(&db, &firm, PRACTICE_PORTAL_THEME)
            .await
            .is_err());
        let themed = "SELECT count(*) FROM firm WHERE portal_theme_brand_key IS NOT NULL";
        assert_eq!(count(&pg, themed).await, 0);
        crate::test_support::accept_writes(&pg, "firm").await;
        seed_portal_theme(&db, &firm, PRACTICE_PORTAL_THEME)
            .await
            .unwrap();
        assert_eq!(count(&pg, themed).await, 1);
    })
    .await;
}

#[tokio::test]
async fn an_unstorable_template_body_names_the_template_and_writes_no_row() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let storage = crate::test_support::MemoryStorage::default();
        storage
            .fail_before_write
            .store(1, std::sync::atomic::Ordering::SeqCst);
        let storage: std::sync::Arc<dyn cloud::StorageService> = std::sync::Arc::new(storage);
        let mut report = SeedReport::default();
        let error = refusal(seed_templates(&db, &storage, SEEDED_TEMPLATES, &mut report).await);
        assert!(error.starts_with(SEEDED_TEMPLATES[0].label));
        assert!(error.contains("ingest body asset"));
        assert_eq!(count(&pg, "SELECT count(*) FROM template").await, 0);
    })
    .await;
}

/// A stale anchor key and a stale Jurisdiction on rows the seed already owns.
#[tokio::test]
async fn entity_seed_reconciles_the_anchor_key_and_jurisdiction_of_existing_rows() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let mut report = SeedReport::default();
        seed_jurisdictions(&db, &mut report).await.unwrap();
        seed_entity_types(&db, &mut report).await.unwrap();
        let yaml = format!(
            "{}  - name: Sample Holdings\n    entity_type:\n      name: C-Corp\n      jurisdiction:\n        name: Nevada\n",
            canonical::ENTITY
        );
        seed_entities(&db, &yaml, "Entity.yaml", &mut report).await.unwrap();
        // The anchor key sits on the wrong row, and the firm is domiciled elsewhere.
        execute(&pg, "UPDATE entity SET firm_anchor_key=NULL").await;
        execute(
            &pg,
            "UPDATE entity SET firm_anchor_key='sample holdings' WHERE name='Sample Holdings'",
        )
        .await;
        execute(
            &pg,
            "UPDATE entity SET jurisdiction_id=(SELECT id FROM jurisdiction WHERE name='Global')",
        )
        .await;

        refuse_writes(&pg, "entity").await;
        let step = seed_entities(&db, &yaml, "Entity.yaml", &mut report).await;
        assert!(step.is_err());
        crate::test_support::accept_writes(&pg, "entity").await;

        let before = report.entities_inserted;
        seed_entities(&db, &yaml, "Entity.yaml", &mut report).await.unwrap();
        assert_eq!(report.entities_inserted, before);
        let rows: Vec<(String, Option<String>, String)> = sqlx::query_as(
            "SELECT e.name,e.firm_anchor_key,j.name FROM entity e \
             JOIN jurisdiction j ON j.id=e.jurisdiction_id ORDER BY e.name",
        )
        .fetch_all(pg.pool())
        .await
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].1, Some(FIRM_ENTITY_NAME.to_lowercase()));
        assert_eq!(rows[0].2, "California");
        assert_eq!(rows[1].1, None);
        assert_eq!(rows[1].2, "Nevada");

        // A claim the database refuses is not mistaken for a lost race.
        execute(&pg, "UPDATE entity SET firm_anchor_key=NULL").await;
        refuse_writes(&pg, "entity").await;
        let step = seed_entities(&db, &yaml, "Entity.yaml", &mut report).await;
        assert!(step.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_brand_worn_by_another_firm_returns_to_the_canonical_seat() {
    with_native_application_fixture(|db, _pg| async move {
        let home = crate::firms::firm_id_for_brand_key(&db, ESTATE_BRAND)
            .await
            .unwrap()
            .unwrap();
        let (other, _) =
            crate::test_support::seed_firm_with_new_brand(&db, "synthetic-practice").await;
        for key in [ESTATE_BRAND, NEON_LAW_BRAND] {
            crate::firms::move_brand(&db, Role::Owner, None, key, other)
                .await
                .unwrap();
        }
        align_canonical_brand_seats(&db, |_| home).await.unwrap();
        let seat = crate::firms::firm_id_for_brand_key(&db, ESTATE_BRAND)
            .await
            .unwrap();
        assert_eq!(seat, Some(home));
        // `neon` is seated by its own step.
        let neon = crate::firms::firm_id_for_brand_key(&db, NEON_LAW_BRAND)
            .await
            .unwrap();
        assert_eq!(neon, Some(other));
    })
    .await;
}

#[tokio::test]
async fn a_drifted_sample_fixture_is_restored_by_the_next_seed() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let storage = memory_storage();
        let environment = crate::DeploymentEnvironment::Dev;
        Box::pin(seed_environment(
            &db,
            &storage,
            environment,
            BrandSeed::Tenant,
        ))
        .await
        .unwrap();
        let drifted =
            "SELECT count(*) FROM person_project_role r JOIN person p ON p.id=r.person_id \
             WHERE p.email='clerk@neonlaw.com' AND r.participation<>'clerk'";
        let misplaced =
            "SELECT count(*) FROM entity e JOIN jurisdiction j ON j.id=e.jurisdiction_id \
             JOIN project p ON p.entity_id=e.id \
             WHERE p.code='sample-litigation' AND j.name<>'Nevada'";
        let widened = "SELECT count(*) FROM question WHERE audience='lawyer'";
        let narrowed = count(&pg, widened).await;
        assert!(narrowed > 0);
        execute(
            &pg,
            "UPDATE person_project_role SET participation='paralegal' WHERE participation='clerk'; \
             UPDATE entity SET jurisdiction_id=(SELECT id FROM jurisdiction WHERE name='Global') \
             WHERE id=(SELECT entity_id FROM project WHERE code='sample-litigation'); UPDATE question SET audience='both'",
        )
        .await;
        assert_eq!(count(&pg, drifted).await, 4);
        assert_eq!(count(&pg, misplaced).await, 1);

        Box::pin(seed_environment(
            &db,
            &storage,
            environment,
            BrandSeed::Tenant,
        ))
        .await
        .unwrap();
        assert_eq!(count(&pg, drifted).await, 0);
        assert_eq!(count(&pg, misplaced).await, 0);
        assert_eq!(count(&pg, widened).await, narrowed);
        assert_eq!(count(&pg, "SELECT count(*) FROM project").await, 4);
    })
    .await;
}

/// `ensure_project_participation` settles on one row: it keeps the seeded
/// value, repairs a drifted one, adopts a concurrent winner, and reports a
/// write the database refuses.
#[tokio::test]
async fn a_participation_seed_settles_on_one_row() {
    with_native_application_fixture(|db, pg| async move {
        let project = crate::test_support::seed_project_id(&db, "sample-matter").await;
        let person = crate::persons::create(&db, &NewPerson::with_role("Sample Clerk", "sample@example.com", Role::Clerk))
            .await
            .unwrap();
        let held = async || {
            let rows: Vec<String> = sqlx::query_scalar(
                "SELECT participation FROM person_project_role WHERE person_id=$1 AND project_id=$2",
            )
            .bind(person.id)
            .bind(project)
            .fetch_all(pg.pool())
            .await
            .unwrap();
            rows
        };

        // Another seed holds the pair, uncommitted, when this one writes it.
        let mut winner = pg.pool().begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *winner)
            .await
            .unwrap();
        sqlx::query("INSERT INTO person_project_role (person_id,project_id,participation) VALUES ($1,$2,'client')")
            .bind(person.id)
            .bind(project)
            .execute(&mut *winner)
            .await
            .unwrap();
        let (seeded, ()) = tokio::join!(
            ensure_project_participation(&db, project, person.id, "clerk"),
            async {
                crate::test_support::until_blocked_by(&pg, pid).await;
                winner.commit().await.unwrap();
            }
        );
        seeded.unwrap();
        assert_eq!(held().await, ["clerk"]);

        // A settled row stays, and a drifted one returns to the Person's own tier.
        for drift in ["clerk", "client"] {
            sqlx::query("UPDATE person_project_role SET participation=$1")
                .bind(drift)
                .execute(pg.pool())
                .await
                .unwrap();
            ensure_project_participation(&db, project, person.id, "clerk").await.unwrap();
            assert_eq!(held().await, ["clerk"]);
        }

        execute(&pg, "DELETE FROM person_project_role").await;
        refuse_writes(&pg, "person_project_role").await;
        let refused = ensure_project_participation(&db, project, person.id, "client").await;
        assert!(refused.is_err());
        assert!(held().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn blog_seeds_refuse_an_unknown_brand_and_a_date_without_an_offset() {
    with_native_application_fixture(|db, pg| async move {
        let mut report = SeedReport::default();
        let handle = |brand: &str, provider: &str| {
            format!("records:\n  - brand: {brand}\n    provider: {provider}\n    handle: SampleHandle\n")
        };
        let error = refusal(
            seed_social_handles(&db, &handle("no-such-brand", "x"), "test.yaml", &mut report).await,
        );
        assert!(error.contains("not a registered Brand"));
        let error = refusal(
            seed_social_handles(&db, &handle(ESTATE_BRAND, "no-such-site"), "test.yaml", &mut report)
                .await,
        );
        assert!(error.starts_with("test.yaml: "));
        assert_eq!(report.social_handles_written, 0);

        let post = |status: &str, date: &str| {
            format!(
                "records:\n  - brand: vesta\n    slug: sample-post\n    title: Sample\n    \
                 description: A post.\n    status: {status}\n    publish_at: \"{date}\"\n    \
                 body_markdown: Body.\n"
            )
        };
        let error =
            refusal(seed_posts(&db, &post("draft", "2026-01-02"), "test.yaml", &mut report).await);
        assert!(error.contains("RFC 3339 with an offset"));
        let unknown_status = post("no-such-status", "2026-01-02T00:00:00Z");
        let error = refusal(seed_posts(&db, &unknown_status, "test.yaml", &mut report).await);
        assert!(error.starts_with("test.yaml: vesta/sample-post: "));
        assert_eq!(count(&pg, "SELECT count(*) FROM post").await, 0);
        assert!(parse::<MailroomRec>("records: [", "broken.yaml")
            .err()
            .is_some_and(|error| error.to_string().starts_with("parse broken.yaml")));
    })
    .await;
}

const TYPED: &str =
    "entity_type:\n        name: {type}\n        jurisdiction:\n          name: {place}\n";

fn reference_entity(name: &str, kind: &str, place: &str, code: &str) -> String {
    let typed = TYPED.replace("{type}", kind).replace("{place}", place);
    format!(
        "lookup_fields:\n  - project_id\n  - reason\nrecords:\n  - reason: counterparty_entity\n    \
         project:\n      code: {code}\n    entity:\n      name: {name}\n      {typed}"
    )
}

fn entity_document(name: &str, kind: &str, place: &str, extra: &str) -> String {
    format!(
        "lookup_fields:\n  - name\n  - entity_type_id\nrecords:\n  - name: {name}\n    \
         entity_type:\n      name: {kind}\n      jurisdiction:\n        name: {place}\n{extra}"
    )
}

#[tokio::test]
async fn an_entity_document_is_refused_by_the_reference_it_cannot_resolve() {
    with_native_application_fixture(|db, pg| async move {
        let owner = actor(Role::Owner);
        let seed = async |yaml: &str, overwrite: bool| {
            reconcile_yaml(
                &db,
                SeedModel::Entity,
                yaml,
                "Sample Firm",
                overwrite,
                &owner,
            )
            .await
        };
        crate::entity_types::find_or_create(&db, "C-Corp")
            .await
            .unwrap();
        crate::jurisdictions::find_or_create(&db, &NewJurisdiction::new("Nevada", "NV", "state"))
            .await
            .unwrap();
        let before = count(&pg, "SELECT count(*) FROM entity").await;
        for (kind, place, reason) in [
            ("Imaginary Type", "Nevada", "unknown entity type"),
            ("C-Corp", "Atlantis", "unknown jurisdiction"),
        ] {
            let error = refusal(seed(&entity_document("Sample Co", kind, place, ""), false).await);
            assert!(error.contains(reason));
        }
        let ein = "    metadata:\n      ein: not-an-ein\n";
        let bad = entity_document("Sample Co", "C-Corp", "Nevada", ein);
        assert!(seed(&bad, false).await.is_err());
        assert_eq!(count(&pg, "SELECT count(*) FROM entity").await, before);

        let good = entity_document("Sample Co", "C-Corp", "Nevada", "");
        assert_eq!(seed(&good, false).await.unwrap().created, 1);
        // Without --overwrite a changed record is left alone.
        let phone = entity_document(
            "Sample Co",
            "C-Corp",
            "Nevada",
            "    phone: \"+17025550100\"\n",
        );
        let kept = seed(&phone, false).await.unwrap();
        assert_eq!((kept.created, kept.updated, kept.unchanged), (0, 0, 1));
        assert!(seed(&bad, true).await.is_err());
        let saved: Option<String> =
            sqlx::query_scalar("SELECT phone FROM entity WHERE name='Sample Co'")
                .fetch_one(pg.pool())
                .await
                .unwrap();
        assert_eq!(saved, None);
    })
    .await;
}

#[tokio::test]
async fn a_project_reference_reuses_a_known_person_and_refuses_unknown_records() {
    with_native_application_fixture(|db, pg| async move {
        crate::test_support::seed_project_id(&db, "sample-matter").await;
        let code: String = sqlx::query_scalar("SELECT code FROM project")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        crate::persons::create(&db, &NewPerson::new("Sample Contact", "sample@example.com"))
            .await
            .unwrap();
        crate::entity_types::find_or_create(&db, "C-Corp").await.unwrap();
        crate::jurisdictions::find_or_create(&db, &NewJurisdiction::new("Nevada", "NV", "state"))
            .await
            .unwrap();
        let owner = actor(Role::Owner);
        let seed = async |yaml: &str| {
            reconcile_yaml(&db, SeedModel::ProjectReference, yaml, "Sample Firm", false, &owner).await
        };
        let person = |email: &str| {
            format!(
                "lookup_fields:\n  - project_id\n  - reason\nrecords:\n  - reason: witness\n    \
                 project:\n      code: {code}\n    person:\n      name: Another Name\n      email: {email}\n"
            )
        };
        let people = count(&pg, "SELECT count(*) FROM person").await;
        assert_eq!(seed(&person("SAMPLE@example.com")).await.unwrap().created, 1);
        assert_eq!(seed(&person("sample@example.com")).await.unwrap().unchanged, 1);
        assert_eq!(count(&pg, "SELECT count(*) FROM person").await, people);
        assert!(seed(&person("not-an-address")).await.is_err());

        for (yaml, reason) in [
            (reference_entity("Sample Co", "C-Corp", "Nevada", "no-such-code"), "unknown project code"),
            (reference_entity("Sample Co", "C-Corp", "Atlantis", &code), "unknown jurisdiction"),
        ] {
            assert!(refusal(seed(&yaml).await).contains(reason));
        }
        let references = "SELECT count(*) FROM project_reference";
        assert_eq!(count(&pg, references).await, 1);
        // The document may not mint a second anchor for the configured Firm.
        crate::entity_commands::create_entity(
            &db,
            "Sample Firm",
            &crate::entity_commands::CreateEntityCommand {
                name: "Sample Firm".into(),
                entity_type_id: crate::entity_types::find_or_create(&db, "Human").await.unwrap().id,
                jurisdiction_id: crate::jurisdictions::find_by_name(&db, "Nevada")
                    .await
                    .unwrap()
                    .unwrap()
                    .id,
            },
        )
        .await
        .unwrap();
        let second = reference_entity("Sample Firm", "C-Corp", "Nevada", &code);
        assert!(seed(&second).await.is_err());
        assert_eq!(count(&pg, references).await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_scoped_address_document_reaches_only_its_matter() {
    with_native_application_fixture(|db, pg| async move {
        let project = crate::test_support::seed_project_id(&db, "sample-matter").await;
        let project = crate::projects::find_by_id(&db, project).await.unwrap().unwrap();
        let person = crate::persons::create(&db, &NewPerson::new("Sample Contact", "sample@example.com"))
            .await
            .unwrap();
        let stranger = crate::test_support::seed_entity(&db).await;
        let named = async |id: Uuid| {
            crate::entities::find_by_id(&db, id).await.unwrap().unwrap()
        };
        let scoped = ReconcileActor {
            project_scope: Some(&project.code),
            ..actor(Role::Lawyer)
        };
        let seed = async |yaml: &str| {
            reconcile_yaml(&db, SeedModel::Address, yaml, "Sample Firm", false, &scoped).await
        };
        let at_entity = |name: &str, kind: &str| {
            format!(
                "lookup_fields: [entity_id, street, zip]\nrecords:\n  - entity:\n      name: {name}\n\
                 {kind}    street: 1 Synthetic Way\n    city: Reno\n    state: NV\n    zip: '89501'\n    country: US\n"
            )
        };
        let written = "SELECT count(*) FROM address WHERE line1='1 Synthetic Way'";

        let error = refusal(seed(&at_entity("No Such Entity", "")).await);
        assert!(error.contains("unambiguous Entity"));
        let refused = seed(&at_entity(&named(stranger).await.name, "")).await.unwrap_err();
        assert!(refused.downcast_ref::<ScopeViolation>().is_some());
        assert_eq!(count(&pg, written).await, 0);

        let own = named(project.entity_id).await;
        let kind = crate::entity_types::find_by_id(&db, own.entity_type_id).await.unwrap().unwrap();
        let typed = format!("      entity_type:\n        name: {}\n", kind.name);
        assert_eq!(seed(&at_entity(&own.name, &typed)).await.unwrap().created, 1);
        let mine = "lookup_fields: [person_id, line1, postal_code]\nrecords:\n  - person:\n      \
             email: sample@example.com\n    line1: 1 Synthetic Way\n    city: Reno\n    region: NV\n    \
             postal_code: '89501'\n    country: US\n";
        assert_eq!(seed(mine).await.unwrap().created, 1);
        assert_eq!(count(&pg, written).await, 2);
        // Naming a Person in a scoped document puts them on that matter.
        let linked = crate::projects::participation_for_person(&db, person.id, project.id).await;
        assert!(linked.unwrap().is_some());
    })
    .await;
}

#[tokio::test]
async fn a_person_document_keeps_roles_phones_and_photos_behind_their_own_checks() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let document = |email: &str, extra: &str| {
            format!(
                "lookup_fields:\n  - email\nrecords:\n  - email: {email}\n    name: Sample Contact\n{extra}"
            )
        };
        let owner = actor(Role::Owner);
        let seed = async |yaml: &str, overwrite: bool, actor: &ReconcileActor<'_>| {
            reconcile_yaml(&db, SeedModel::Person, yaml, "Sample Firm", overwrite, actor).await
        };
        let lawyer = document("sample@firm.example.com", "    role: lawyer\n");
        // No Brand has a website yet, so no domain is approved.
        let error = refusal(seed(&lawyer, false, &owner).await);
        assert!(error.contains("approved domains: none"));
        assert!(seed(&document("not-an-address", ""), false, &owner).await.is_err());
        assert_eq!(count(&pg, "SELECT count(*) FROM person").await, 0);

        crate::test_support::seed_compiled_brands_postgres(&db).await;
        execute(
            &pg,
            "UPDATE brand SET website_url='https://firm.example.com' WHERE brand_key='vesta'",
        )
        .await;
        let lawyer_dry = ReconcileActor {
            dry_run: true,
            ..actor(Role::Lawyer)
        };
        let planned = seed(&lawyer, false, &lawyer_dry).await.unwrap();
        assert!(planned.records[0].warnings[0].contains("cannot assign role `lawyer`"));

        let contact = document("sample@example.com", "");
        assert_eq!(seed(&contact, false, &owner).await.unwrap().created, 1);
        let phone = document("sample@example.com", "    phone: \"+17025550100\"\n");
        let dry = ReconcileActor {
            dry_run: true,
            ..actor(Role::Owner)
        };
        assert_eq!(seed(&phone, false, &dry).await.unwrap().updated, 1);
        assert_eq!(count(&pg, "SELECT count(*) FROM person_phone").await, 0);
        let changed = seed(&phone, true, &owner).await.unwrap();
        assert_eq!(changed.records[0].changed_fields, ["phones"]);
        assert_eq!(count(&pg, "SELECT count(*) FROM person_phone").await, 1);

        let photo = document(
            "sample@example.com",
            "    profile_image_url: https://example.com/sample.png\n",
        );
        refuse_writes(&pg, "person").await;
        assert!(seed(&photo, true, &owner).await.is_err());
        crate::test_support::accept_writes(&pg, "person").await;
        let photos = "SELECT count(*) FROM person WHERE profile_image_url IS NOT NULL";
        assert_eq!(count(&pg, photos).await, 0);
        seed(&photo, true, &owner).await.unwrap();
        assert_eq!(count(&pg, photos).await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_people_and_role_seed_skips_what_is_absent_and_writes_each_tie_once() {
    with_native_application_fixture(|db, pg| async move {
        let project = crate::test_support::seed_project_id(&db, "sample-matter").await;
        let entity = crate::test_support::seed_entity(&db).await;
        let entity = crate::entities::find_by_id(&db, entity).await.unwrap().unwrap().name;
        let client = NewPerson::with_role("Sample Client", "sample@example.com", Role::Client);
        crate::persons::create(&db, &client).await.unwrap();
        let clerk = NewPerson::with_role("Sample Clerk", "clerk@neonlaw.com", Role::Client);
        crate::persons::create(&db, &clerk).await.unwrap();
        let mut report = SeedReport::default();

        let ties = [
            ("sample@example.com", "sample-matter", entity.as_str()),
            ("absent@example.com", "sample-matter", entity.as_str()),
            ("sample@example.com", "absent-matter", "Absent Holdings"),
        ];
        let mut testimonials = String::from("records:\n");
        let mut entity_roles = testimonials.clone();
        let mut project_roles = testimonials.clone();
        for (email, matter, entity) in ties {
            let person = format!("  - person:\n      email: {email}\n");
            write!(testimonials, "{person}    project:\n      codename: {matter}\n    quote: Clear advice.\n").unwrap();
            write!(entity_roles, "{person}    entity:\n      name: {entity}\n    role: member\n").unwrap();
            write!(project_roles, "{person}    project:\n      codename: {matter}\n    role: client\n").unwrap();
        }
        for _ in 0..2 {
            seed_testimonials(&db, &testimonials, &mut report).await.unwrap();
            seed_person_entity_roles(&db, &entity_roles, &mut report).await.unwrap();
            seed_person_project_roles(&db, &project_roles, &mut report).await.unwrap();
        }
        assert_eq!(report.person_entity_roles_inserted, 1);
        assert_eq!(report.person_project_roles_inserted, 1);
        for table in [
            "SELECT count(*) FROM testimonial WHERE quote='Clear advice.'",
            "SELECT count(*) FROM entity_role WHERE role='member'",
            "SELECT count(*) FROM person_project_role WHERE participation='client'",
        ] {
            assert_eq!(count(&pg, table).await, 1);
        }
        assert!(crate::projects::find_by_id(&db, project).await.unwrap().is_some());

        // An unknown tier grants nothing beyond a client.
        let users = "records:\n  - person:\n      email: clerk@neonlaw.com\n    role: clerk\n  - person:\n      email: sample@example.com\n    role: visitor\n";
        seed_user_roles(&db, users, &mut report).await.unwrap();
        let clerks: Vec<String> = sqlx::query_scalar("SELECT email FROM person WHERE role='clerk'")
            .fetch_all(pg.pool())
            .await
            .unwrap();
        assert_eq!(clerks, ["clerk@neonlaw.com"]);

        let question = "records:\n  - code: sample_question\n    prompt: What happened?\n";
        seed_questions(&db, question, &mut report).await.unwrap();
        let stored = crate::questions::find_by_code(&db, "sample_question").await.unwrap().unwrap();
        assert_eq!(stored.answer_type, "string");
        assert_eq!(stored.audience, crate::questions::AUDIENCE_BOTH);
    })
    .await;
}

/// A deployment whose Owner is not the fixture Owner names its own as the
/// accountable Lawyer on every sample matter.
#[tokio::test]
async fn the_configured_owner_is_accountable_for_every_sample_matter() {
    let configured = |value: &str| bootstrap_owner_email_from(Some(value.to_owned()));
    assert_eq!(configured(" owner@example.com "), "owner@example.com");
    assert_eq!(configured("  "), DEFAULT_BOOTSTRAP_OWNER_EMAIL);
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let mut report = SeedReport::default();
        seed_canonical(&db, &memory_storage()).await.unwrap();
        Box::pin(seed_role_matrix_sample(
            &db,
            &memory_storage(),
            &mut report,
            None,
            "owner@example.com",
        ))
        .await
        .unwrap();
        let accountable =
            "SELECT count(*) FROM person_project_role r JOIN person p ON p.id=r.person_id \
             WHERE p.email='owner@example.com' AND p.role='owner' AND r.participation='owner'";
        assert_eq!(count(&pg, accountable).await, 4);
    })
    .await;
}

#[tokio::test]
async fn a_malformed_bundled_template_is_named_and_a_mislabeled_one_keeps_its_filename_code() {
    let bare = SeededTemplate {
        label: "sample/bare.md",
        markdown: "No frontmatter",
    };
    let broken = SeededTemplate {
        label: "sample/broken.md",
        markdown: "---\ncode: broken\n---\nBody\n",
    };
    let mislabeled = SeededTemplate {
        label: "sample/sample_letter.md",
        markdown:
            "---\ntitle: Sample Letter\ncode: another_code\nrespondent_type: person\n---\nBody\n",
    };
    assert!(refusal(public_templates(&[bare])).contains("missing frontmatter"));
    assert!(refusal(template_code("..")).contains("no filename stem"));
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let mut report = SeedReport::default();
        for (template, reason) in [
            (bare, "missing YAML frontmatter"),
            (broken, "parse frontmatter"),
        ] {
            let step = seed_templates(&db, &memory_storage(), &[template], &mut report).await;
            let error = refusal(step);
            assert!(error.starts_with(template.label));
            assert!(error.contains(reason));
        }
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::sync::Arc::new(log.reopen().unwrap()));
        let logging = tracing::subscriber::set_default(subscriber.finish());
        seed_templates(&db, &memory_storage(), &[mislabeled], &mut report)
            .await
            .unwrap();
        drop(logging);
        let logged = std::fs::read_to_string(log.path()).unwrap();
        assert!(logged.contains("another_code"), "{logged}");
        let stored = crate::templates::list_current(&db).await.unwrap();
        let codes: Vec<&str> = stored
            .iter()
            .map(|template| template.code.as_str())
            .collect();
        assert_eq!(codes, ["sample_letter"]);
    })
    .await;
}

/// A house Brand the database refuses to attach stops the boot.
#[tokio::test]
async fn a_house_brand_that_cannot_be_attached_stops_the_seed() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        sqlx::raw_sql(
            "CREATE FUNCTION refuse_brand() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'synthetic refusal'; END $$; \
             CREATE TRIGGER refuse_brand BEFORE INSERT ON firm_brand FOR EACH ROW \
             WHEN (NEW.brand_key = 'signals') EXECUTE FUNCTION refuse_brand()",
        )
        .execute(pg.pool())
        .await
        .unwrap();
        assert!(seed_canonical(&db, &memory_storage()).await.is_err());
        let attached: i64 =
            sqlx::query_scalar("SELECT count(*) FROM firm_brand WHERE brand_key='signals'")
                .fetch_one(pg.pool())
                .await
                .unwrap();
        assert_eq!(attached, 0);
    })
    .await;
}

/// Another boot wins the row between this seed's read and its write.
#[tokio::test]
async fn a_seed_that_loses_a_race_keeps_the_winning_row() {
    use crate::faulty_postgres::refused_after_interleaving;
    with_native_application_fixture(|db, pg| async move {
        let project = crate::test_support::seed_project_id(&db, "sample-matter").await;
        let person = NewPerson::with_role("Sample Clerk", "sample@example.com", Role::Clerk);
        let person = crate::persons::create(&db, &person).await.unwrap().id;
        let refused = refused_after_interleaving(
            &pg,
            "SELECT id FROM project WHERE id=$1 FOR UPDATE",
            &format!("INSERT INTO person_project_role (person_id,project_id,participation) VALUES ('{person}','{project}','clerk')"),
            &mut |db, _| {
                Box::pin(async move {
                    ensure_project_participation(&db, project, person, "clerk").await.is_err()
                })
            },
        )
        .await;
        assert!(!refused);
        assert_eq!(count(&pg, "SELECT count(*) FROM person_project_role").await, 1);

        let refused = refused_after_interleaving(
            &pg,
            "INSERT INTO jurisdiction",
            "INSERT INTO jurisdiction (name,code,jurisdiction_type) VALUES ('Nevada','NV','state') \
             ON CONFLICT DO NOTHING; INSERT INTO jurisdiction (name) VALUES ('California') ON CONFLICT DO NOTHING; \
             INSERT INTO jurisdiction (name) VALUES ('Global') ON CONFLICT DO NOTHING",
            &mut |db, _| {
                Box::pin(async move {
                    seed_jurisdictions(&db, &mut SeedReport::default()).await.is_err()
                })
            },
        )
        .await;
        assert!(!refused);
        let doubled = "SELECT count(*) FROM (SELECT name FROM jurisdiction GROUP BY name HAVING count(*)>1) d";
        assert_eq!(count(&pg, doubled).await, 0);
    })
    .await;
}

/// Two boots open the practice Firm at once, and the membership step after it
/// reports a store that stops answering.
#[tokio::test]
async fn a_firm_another_boot_opened_is_adopted_and_a_failed_step_is_reported() {
    use crate::fault_sweep_tests::sweep;
    use crate::faulty_postgres::refused_after_interleaving;
    with_native_application_fixture(|db, pg| async move {
        let mut report = SeedReport::default();
        seed_jurisdictions(&db, &mut report).await.unwrap();
        seed_entity_types(&db, &mut report).await.unwrap();
        seed_entities(&db, canonical::ENTITY, "Entity.yaml", &mut report)
            .await
            .unwrap();
        let admin = NewPerson::with_role("Sample Admin", INITIAL_ADMIN_DRI_EMAIL, Role::Admin);
        crate::persons::create(&db, &admin).await.unwrap();
        let other = format!(
            "INSERT INTO firm (id,name,slug,status,entity_id) \
             SELECT gen_random_uuid(),name,'sample-firm','active',id FROM entity WHERE name='{FIRM_ENTITY_NAME}'"
        );
        let refused = refused_after_interleaving(&pg, "INSERT INTO firm (", &other, &mut |db, _| {
            Box::pin(async move { ensure_practice_firm(&db).await.is_err() })
        })
        .await;
        assert!(!refused);
        let opened = "SELECT count(*) FROM firm f JOIN entity e ON e.id=f.entity_id AND e.name=f.name";
        assert_eq!(count(&pg, opened).await, 1);

        let firm = ensure_practice_firm(&db).await.unwrap().id;
        sweep(&pg, "memberships", move |db, _| async move {
            seed_member_roles(&db, firm, SeedMembers::Everyone).await.is_err()
        })
        .await;
    })
    .await;
}

/// A claimant publishes its Entity while another boot waits for it.
#[tokio::test]
async fn a_waiting_seed_continues_once_the_claimed_entity_is_visible() {
    with_native_application_fixture(|db, pg| async move {
        crate::test_support::seed_entity(&db).await;
        let (waited, ()) = tokio::join!(
            wait_for_seed_entity(&db, "Sample Holdings"),
            execute(&pg, "UPDATE entity SET name='Sample Holdings'")
        );
        waited.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_contact_that_cannot_be_stored_is_named_and_a_repeated_number_is_added_once() {
    with_native_application_fixture(|db, pg| async move {
        let person = NewPerson::new("Sample Contact", "sample@example.com");
        let person = crate::persons::create(&db, &person).await.unwrap().id;
        let phone = |e164: &str| SeedPhone {
            e164: e164.to_owned(),
            label: crate::person_phones::PhoneLabel::Mobile,
            primary: true,
        };
        let other = NewPerson::new("Sample Client", "taken@example.com");
        crate::persons::create(&db, &other).await.unwrap();
        let error = refusal(record_aliases(&db, person, &["taken@example.com".to_owned()]).await);
        assert!(error.starts_with("alias `taken@example.com`"));
        let error = refusal(record_phones(&db, person, &[phone("not a number")]).await);
        assert!(error.starts_with("phone not a number"));
        assert_eq!(count(&pg, "SELECT count(*) FROM person_phone").await, 0);

        let wanted = [phone("+17025550123"), phone("+17025550123")];
        let additions = additional_phones(&db, person, &wanted).await.unwrap();
        assert_eq!(additions.len(), 1);
    })
    .await;
}

/// Every statement an import depends on is reported when it fails, whatever
/// the record's model.
#[tokio::test]
async fn an_operator_import_reports_every_failed_statement() {
    with_native_application_fixture(|db, pg| async move {
        let mut report = SeedReport::default();
        seed_jurisdictions(&db, &mut report).await.unwrap();
        seed_entity_types(&db, &mut report).await.unwrap();
        let project = crate::test_support::seed_project_id(&db, "sample-matter").await;
        let mut people = Vec::new();
        for (name, email, role) in [
            ("Sample Lawyer", "lawyer@example.com", Role::Lawyer),
            ("Sample Client", "sample@example.com", Role::Client),
        ] {
            let person = crate::persons::create(&db, &NewPerson::with_role(name, email, role))
                .await
                .unwrap();
            let side = crate::projects::participation_for_role(role);
            crate::projects::add_participation(&db, project, person.id, side).await.unwrap();
            people.push(person.id);
        }
        let lawyer = people[0];
        let holdings = "lookup_fields:\n  - name\n  - entity_type_id\nrecords:\n  - name: Sample Holdings\n    entity_type:\n      name: C-Corp\n      jurisdiction:\n        name: Nevada\n";
        let owned = format!("{holdings}    phone: \"+17025550123\"\n");
        for (model, yaml, overwrite) in [
            (
                SeedModel::Person,
                "lookup_fields:\n  - email\nrecords:\n  - email: sample@example.com\n    name: Sample Contact\n    profile_image_url: https://example.com/portrait.png\n".to_owned(),
                true,
            ),
            (SeedModel::Entity, holdings.to_owned(), false),
            (SeedModel::Entity, owned, true),
            (
                SeedModel::Address,
                "lookup_fields:\n  - person_id\n  - line1\n  - postal_code\nrecords:\n  - person:\n      email: sample@example.com\n    line1: 1 Sample Way\n    city: Reno\n    region: NV\n    postal_code: \"89501\"\n    country: US\n".to_owned(),
                false,
            ),
        ] {
            let role = if model == SeedModel::Address { Role::Lawyer } else { Role::Owner };
            let unreported = crate::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let yaml = yaml.clone();
                Box::pin(async move {
                    let actor = ReconcileActor {
                        actor_person_id: Some(lawyer),
                        ..actor(role)
                    };
                    reconcile_yaml(&db, model, &yaml, "Sample Firm", overwrite, &actor)
.await
.is_err()
                })
            })
            .await;
            assert_eq!((model.term(), unreported), (model.term(), Vec::new()));
        }
        for held in [
            "SELECT count(*) FROM person WHERE profile_image_url='https://example.com/portrait.png'",
            "SELECT count(*) FROM entity WHERE name='Sample Holdings' AND phone IS NOT NULL",
            "SELECT count(*) FROM address WHERE line1='1 Sample Way'",
        ] {
            assert_eq!(count(&pg, held).await, 1);
        }
    })
    .await;
}

#[tokio::test]
async fn an_import_with_the_wrong_lookup_fields_is_refused_for_every_model() {
    with_native_application_fixture(|db, pg| async move {
        for model in [
            SeedModel::Person,
            SeedModel::Entity,
            SeedModel::Address,
            SeedModel::PersonProjectRole,
            SeedModel::PersonEntityRole,
            SeedModel::RelationshipLog,
            SeedModel::ProjectReference,
        ] {
            let yaml = "lookup_fields:\n  - nothing\nrecords: []\n";
            let owner = actor(Role::Owner);
            let step = reconcile_yaml(&db, model, yaml, "Sample Firm", false, &owner);
            assert!(refusal(step.await).contains("lookup_fields"));
        }
        let person = OperatorReferencedPersonRef {
            name: "Sample Contact".into(),
            email: "sample@example.com".into(),
        };
        let planned = resolve_reference_party(&db, "Sample Firm", true, Some(person), None).await;
        assert!(planned.unwrap().is_none());
        let created = "SELECT count(*) FROM person WHERE email='sample@example.com'";
        assert_eq!(count(&pg, created).await, 0);
    })
    .await;
}
