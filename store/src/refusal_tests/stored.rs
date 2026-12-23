//! Rows holding a value this release does not know: written by a later release or edited by hand. Each reader skips
//! or refuses the row. None of them guesses a role, a status, or a party.

use super::{count, with_postgres};
use crate::application_store::ApplicationStore;
use crate::persons::{self, NewPerson, Role};
use crate::postgres::PostgresDb;
use crate::test_support::{dri_person, seed_firm_with_new_brand, seed_project_on_firm};
use uuid::Uuid;

/// Take the checks, triggers and column rules off `table`, then run `change`.
async fn rewrite(pg: &PostgresDb, table: &str, change: &str) {
    let sql = format!(
        "DO $$ DECLARE c text; BEGIN FOR c IN SELECT conname FROM pg_constraint \
         WHERE conrelid='{table}'::regclass AND contype='c' \
         LOOP EXECUTE format('ALTER TABLE {table} DROP CONSTRAINT %I', c); END LOOP; END $$; \
         ALTER TABLE {table} DISABLE TRIGGER USER; {change}"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pg.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn an_unknown_transcript_entry_is_left_out_of_the_transcript() {
    use crate::assistant_turns::{append, history, NewTurn, TurnKind};
    use crate::matter_workspace::{self, NewWorkspaceTurn};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, person) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let project = seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        for content in ["first", "second"] {
            let turn = NewTurn {
                person_id: person,
                kind: TurnKind::Prompt,
                content: content.into(),
                tool_name: None,
                input_tokens: None,
                output_tokens: None,
            };
            append(&db, turn).await.unwrap();
            let turn = NewWorkspaceTurn {
                project_id: project.id,
                person_id: person,
                kind: TurnKind::Prompt,
                content: content.into(),
                tool_name: None,
            };
            matter_workspace::append(&pg, &turn).await.unwrap();
        }
        for table in ["assistant_turn", "matter_workspace_turn"] {
            let change = format!("UPDATE {table} SET kind='thought' WHERE content='first'");
            rewrite(&pg, table, &change).await;
        }
        let kept = history(&db, person).await.unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].content, "second");
        let kept = matter_workspace::history(&pg, project.id).await.unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].content, "second");
    })
    .await;
}

#[tokio::test]
async fn an_unknown_phone_label_or_delegation_basis_is_not_shown_as_a_known_one() {
    use crate::delegations::{self, Basis, DelegationError, NewDelegation};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let lawyer = NewPerson::with_role("Sample Lawyer", "lawyer@example.com", Role::Lawyer);
        let lawyer = persons::create(&db, &lawyer).await.unwrap().id;
        let mut clients = Vec::new();
        for email in ["one@example.com", "two@example.com"] {
            let client = NewPerson::new("Sample Client", email);
            clients.push(persons::create(&db, &client).await.unwrap().id);
        }
        let label = crate::person_phones::PhoneLabel::Mobile;
        crate::person_phones::set_phone(&db, clients[0], "+17025550100", label, true)
            .await
            .unwrap();
        rewrite(&pg, "person_phone", "UPDATE person_phone SET label='pager'").await;
        let phones = crate::person_phones::list_phones(&db, clients[0])
            .await
            .unwrap();
        assert!(phones.is_empty());

        let new = NewDelegation {
            delegate_person_id: clients[0],
            subject_person_id: clients[1],
            basis: Basis::Assistant,
            instrument_reference: None,
            granted_by_person_id: lawyer,
            subject_notified_at: None,
            subject_notified_channel: None,
        };
        let granted = delegations::grant(&db, &new).await.unwrap();
        let nobody = Uuid::new_v4();
        assert!(matches!(
            delegations::revoke(&db, granted.id, nobody).await,
            Err(DelegationError::NoSuchPerson(id)) if id == nobody
        ));
        let live = async |person| {
            delegations::live_for_subject(&db, person)
                .await
                .unwrap()
                .len()
        };
        assert_eq!((live(clients[1]).await, live(lawyer).await), (1, 0));
        rewrite(
            &pg,
            "person_delegate",
            "UPDATE person_delegate SET basis='assumed'",
        )
        .await;
        assert_eq!(live(clients[1]).await, 0);
        assert!(delegations::find_by_id(&db, granted.id)
            .await
            .unwrap()
            .is_none());
    })
    .await;
}

#[tokio::test]
async fn an_unknown_role_mail_provider_or_clause_list_is_an_error() {
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let person = dri_person(&db).await;
        rewrite(&pg, "firm", "UPDATE firm SET mail_provider='pigeon'").await;
        assert!(matches!(
            crate::firms::mail_provider(firm).await,
            Err(crate::firms::FirmError::InvalidMailProvider)
        ));
        let gmail = model::mail_provider::MailProvider::Gmail;
        let nowhere = Uuid::new_v4();
        assert!(matches!(
            crate::firms::set_mail_provider(&db, Role::Owner, None, nowhere, gmail).await,
            Err(crate::firms::FirmError::NoSuchFirm(id)) if id == nowhere
        ));

        let library = rules::clauses::library_clauses().unwrap();
        crate::clauses::seed(&pg, &library).await.unwrap();
        assert!(!crate::clauses::catalog().await.unwrap().is_empty());
        for change in [
            "UPDATE clause SET aliases='{\"not\":\"a list\"}'",
            "UPDATE clause SET inputs='\"not a list\"'",
        ] {
            rewrite(&pg, "clause", change).await;
            assert!(matches!(
                crate::clauses::catalog().await,
                Err(crate::clauses::ClauseError::Library(_))
            ));
        }

        rewrite(&pg, "person", "UPDATE person SET role='visitor'").await;
        assert!(persons::find_by_id(&db, person).await.is_err());
        let granted = crate::firms::grant_membership(&db, Role::Owner, None, person, firm).await;
        assert!(granted.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_relationship_naming_an_unknown_party_is_skipped_and_a_wild_confidence_is_refused() {
    use crate::relationships::{all, record, Endpoint, NewRelationship, RelationshipError};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, dri) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let project = seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        let edge = NewRelationship {
            from: Endpoint::Person,
            from_id: dri,
            to: Endpoint::Entity,
            to_id: project.entity_id,
            kind: "family".into(),
            confidence_pct: 90,
            source_kind: "manual".into(),
            source_id: Some(project.id),
            detail: None,
        };
        record(&db, &edge).await.unwrap();
        assert_eq!(all(&db).await.unwrap()[0].source_id, Some(project.id));
        let wild = "UPDATE relationship SET confidence_pct=9999999999";
        rewrite(&pg, "\"relationship\"", wild).await;
        assert!(matches!(all(&db).await, Err(RelationshipError::Invalid(_))));
        let party = "UPDATE relationship SET \"out\"=jsonb_set(\"out\",'{tb}','\"vessel\"')";
        rewrite(&pg, "\"relationship\"", party).await;
        assert!(all(&db).await.unwrap().is_empty());
        assert_eq!(count(&pg, "SELECT count(*) FROM relationship").await, 1);
        crate::test_support::hide_table(&pg, "person").await;
        let named = crate::relationships::endpoint_name(&db, Endpoint::Person, dri).await;
        assert!(matches!(named, Err(RelationshipError::Engine(_))));
        crate::test_support::restore_table(&pg, "person").await;
        crate::test_support::hide_table(&pg, "entity").await;
        let entity = project.entity_id;
        let named = crate::relationships::endpoint_name(&db, Endpoint::Entity, entity).await;
        assert!(matches!(named, Err(RelationshipError::Engine(_))));
    })
    .await;
}

#[tokio::test]
async fn an_unreadable_code_rename_job_is_an_error_and_moves_nothing() {
    use crate::project_code_rename::{apply_repository_url, load, rename_project_code};
    with_postgres(async {
        let db = ApplicationStore::uninitialized();
        let pg = PostgresDb::application().await.unwrap();
        let (firm, _) = seed_firm_with_new_brand(&db, "sample-brand").await;
        let project = seed_project_on_firm(&db, Some(firm), "Sample matter").await;
        rename_project_code(&db, project.id, "sample-renamed")
            .await
            .unwrap();
        let job: Uuid = sqlx::query_scalar("SELECT id FROM project_code_rename")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        assert_eq!(load(&pg, job).await.unwrap().new_code, "sample-renamed");
        let change = "UPDATE project_code_rename SET follow_ups='{\"not\":\"a list\"}'";
        rewrite(&pg, "project_code_rename", change).await;
        assert!(load(&pg, job).await.is_err());
        assert!(apply_repository_url(&pg, job).await.is_err());
        let done = "SELECT count(*) FROM project_code_rename WHERE completed_at IS NOT NULL";
        assert_eq!(count(&pg, done).await, 0);
    })
    .await;
}

#[tokio::test]
async fn an_unknown_push_receipt_status_is_never_read_as_a_delivery() {
    use crate::postgres::forgejo_push_webhook_journal::{
        by_event_key, journal_verified_push, NewPushReceipt,
    };
    with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let updates = serde_json::json!([{ "ref": "refs/heads/sample" }]);
        let push = NewPushReceipt {
            delivered_at: chrono::Utc::now(),
            repo_full_name: "sample/sample".into(),
            ref_updates: updates,
            payload: "{}".into(),
        };
        let receipt = journal_verified_push(&pg, &push).await.unwrap();
        let table = "forgejo_push_webhook_journal";
        rewrite(
            &pg,
            table,
            "UPDATE forgejo_push_webhook_journal SET status='elsewhere'",
        )
        .await;
        assert!(matches!(
            by_event_key(&pg, &receipt.event_key).await,
            Err(sqlx::Error::ColumnDecode { index, .. }) if index == "status"
        ));
    })
    .await;
}
