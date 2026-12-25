//! Writes a trigger swallows or another writer overtakes, and requests for a
//! record that is not on file. Each is refused by name or reads as absent.

use uuid::Uuid;

use super::{with_postgres, ApplicationStore, PostgresDb, Role};
use crate::firm_side::tests::matter;
use crate::test_support::{dri_person, seed_firm_with_new_brand, seed_project_on_firm};

async fn execute(pg: &PostgresDb, sql: impl Into<String>) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.into()))
        .execute(pg.pool())
        .await
        .unwrap();
}

async fn open_store() -> (ApplicationStore, PostgresDb) {
    let pg = PostgresDb::application().await.unwrap();
    (pg.clone().into(), pg)
}

/// Every UPDATE of `table` reports success and changes nothing.
async fn swallow_updates(pg: &PostgresDb, table: &str) {
    let trigger = format!(
        "CREATE OR REPLACE FUNCTION swallow_row() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RETURN NULL; END $$; \
         CREATE TRIGGER a_swallow_row BEFORE UPDATE ON {table} \
         FOR EACH ROW EXECUTE FUNCTION swallow_row()"
    );
    execute(pg, trigger).await;
}

#[tokio::test]
async fn an_update_that_changes_no_row_is_never_reported_as_saved() {
    use crate::persons::PersonEdit;
    use crate::templates::{Scope, TemplateError, Version};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let person = dri_person(&db).await;
        swallow_updates(&pg, "person").await;
        let edit = PersonEdit {
            name: Some("Renamed Person".into()),
            ..PersonEdit::default()
        };
        let edited = crate::postgres::people::edit(&pg, &db, person, &edit).await;
        assert!(edited.unwrap().is_none());

        let version = |title: &str| Version {
            title: title.into(),
            respondent_type: "person".into(),
            asset_id: None,
            form_code: None,
            kind: None,
            source_commit_sha: None,
        };
        let save = async |title: &str| {
            let version = version(title);
            crate::postgres::templates::save_version(
                &pg,
                Scope::Shared,
                "sample_letter",
                &version,
                None,
            )
            .await
        };
        save("First").await.unwrap();
        swallow_updates(&pg, "template").await;
        assert!(matches!(
            save("Second").await,
            Err(TemplateError::CurrentVersionTaken)
        ));
        let shared = crate::postgres::templates::list(&pg, Some(Scope::Shared)).await;
        assert_eq!(shared.unwrap().len(), 1);
        // A writer that skips the version lock still meets the unique key.
        let mut conn = pg.pool().acquire().await.unwrap();
        let key = crate::templates::current_key_in(Scope::Shared, "sample_letter");
        let third = version("Third");
        let taken = crate::postgres::templates::insert_version(
            &mut conn,
            Scope::Shared,
            "sample_letter",
            &third,
            None,
            Some(&key),
        );
        assert!(matches!(
            taken.await,
            Err(TemplateError::CurrentVersionTaken)
        ));
    })
    .await;
}

#[tokio::test]
async fn a_change_to_a_record_not_on_file_names_what_is_missing() {
    use crate::firms::FirmError;
    with_postgres(async {
        let (db, pg) = open_store().await;
        let absent = Uuid::new_v4();
        let owner = dri_person(&db).await;
        let gmail = model::mail_provider::MailProvider::Gmail;
        assert!(matches!(
            crate::firms::set_mail_provider(&db, Role::Owner, Some(owner), absent, gmail).await,
            Err(FirmError::NoSuchFirm(firm)) if firm == absent
        ));
        let labels = crate::deadline_proposals::source_labels(&pg, absent, &[], true).await;
        assert!(labels.unwrap().is_empty());
        assert!(crate::postgres::matter::row_json("unknown").is_err());
    })
    .await;
}

#[tokio::test]
async fn a_notation_history_never_adopted_stops_every_reader_of_it() {
    crate::test_support::with_captured_postgres(async {
        let (_, pg) = open_store().await;
        let m = matter(&pg).await;
        let scope = crate::postgres::history::Family::Notation.scope();
        execute(
            &pg,
            format!("UPDATE mirror_backfill_run SET status='running',completed_at=NULL WHERE scope='{scope}'"),
        )
        .await;
        let projects = [m.project_id];
        let agreements = crate::onboarding::agreements(&pg, &projects).await;
        assert!(matches!(agreements, Err(sqlx::Error::Configuration(_))));
        let pending = crate::onboarding::pending_esign(&pg, &projects).await;
        assert!(matches!(pending, Err(sqlx::Error::Configuration(_))));
        let term = crate::contingency_terms::NewContingencyTerm {
            effective_on: chrono::Utc::now().date_naive(),
            tiers: vec![crate::contingency_terms::ContingencyTier {
                stage_definition_id: m.intake,
                fee_bps: 3_000,
            }],
            costs_deducted: crate::contingency_terms::CostsDeducted::AfterFee,
            rate_cents_per_hour: None,
            fee_agreement_notation_id: Uuid::new_v4(),
        };
        let recorded = crate::contingency_terms::record(&pg, m.project_id, m.lawyer, &term).await;
        assert!(matches!(
            recorded,
            Err(crate::contingency_terms::ContingencyTermError::Database(
                sqlx::Error::Configuration(_)
            ))
        ));
    })
    .await;
}

/// A trigger can raise a unique violation that names no constraint.
#[tokio::test]
async fn an_error_that_names_no_constraint_stays_a_database_error() {
    use crate::postgres::matter::MatterAuthorityError;
    with_postgres(async {
        let (_, pg) = open_store().await;
        let raised = sqlx::raw_sql("DO $$ BEGIN RAISE unique_violation; END $$")
            .execute(pg.pool())
            .await
            .unwrap_err();
        assert!(matches!(
            MatterAuthorityError::from(raised),
            MatterAuthorityError::Query(sqlx::Error::Database(_))
        ));
    })
    .await;
}

/// The store loses the row between the two reads a caller makes, or another
/// writer changes whose row it is.
#[tokio::test]
async fn an_overtaken_step_reports_the_row_it_found() {
    use crate::faulty_postgres::refused_after_interleaving;
    use crate::persons::{NewPerson, PersonError};
    with_postgres(async {
        let (_, pg) = open_store().await;
        let taken = "sample@example.com";
        let winner = format!(
            "WITH p AS (INSERT INTO person (name,email,role) VALUES ('First','{taken}','client') \
             RETURNING id) INSERT INTO person_mailbox (id,person_id) SELECT '{taken}',id FROM p"
        );
        let refused =
            refused_after_interleaving(&pg, "INSERT INTO person", &winner, &mut |db, pg| {
                Box::pin(async move {
                    let late = NewPerson::new("Second", taken);
                    let found = crate::postgres::people::find_or_create(&pg, &db, &late).await;
                    found.map_or(true, |person| person.name != "First")
                })
            })
            .await;
        assert!(!refused);
        assert!(matches!(
            crate::postgres::people::classify(sqlx::Error::RowNotFound),
            PersonError::Postgres(_)
        ));
    })
    .await;
}

#[tokio::test]
async fn a_lone_person_ends_the_graph_walk_early() {
    with_postgres(async {
        let (db, pg) = open_store().await;
        let person = dri_person(&db).await;
        crate::postgres_graph::project_graph(&pg).await.unwrap();
        let view = crate::postgres_graph_views::lawyer_view(&pg, person, &[], 3).await;
        let view = view.unwrap();
        assert_eq!((view.nodes.len(), view.edges.len()), (1, 0));
    })
    .await;
}

#[tokio::test]
async fn a_phone_table_of_another_shape_is_an_error_and_not_an_empty_list() {
    use crate::person_phones::{list_phones, set_phone, PhoneLabel};
    with_postgres(async {
        let (db, pg) = open_store().await;
        let person = dri_person(&db).await;
        set_phone(&db, person, "+17025550100", PhoneLabel::Mobile, true)
            .await
            .unwrap();
        execute(
            &pg,
            "ALTER TABLE person_phone RENAME TO held; \
             CREATE VIEW person_phone AS SELECT id,person_id,e164,label, \
             is_primary::text AS is_primary,inserted_at,updated_at FROM held",
        )
        .await;
        assert!(list_phones(&db, person).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_matter_with_no_firm_has_no_pages_to_replace() {
    with_postgres(async {
        let (db, pg) = open_store().await;
        let project = seed_project_on_firm(&db, None, "Sample matter").await;
        assert!(crate::postgres::matter_pages::replace(&pg, project.id, &[])
            .await
            .is_err());
        let (firm, _) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let owned = seed_project_on_firm(&db, Some(firm), "Owned matter").await;
        let pages = crate::postgres::matter_pages::replace(&pg, owned.id, &[]).await;
        assert!(pages.unwrap().is_empty());
    })
    .await;
}
