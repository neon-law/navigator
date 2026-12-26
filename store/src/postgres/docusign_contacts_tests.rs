use uuid::Uuid;

use super::{participation, projects, PostgresDb};
use crate::docusign_contacts::{
    self, DocuSignContact, DocuSignContactAction, FakeDocuSignAddressBook,
};
use crate::postgres::fixtures::{connect, fresh_schema};
use crate::projects::NewProject;

async fn seed_firm(pg: &PostgresDb, slug: &str) -> (Uuid, Uuid, Uuid) {
    let entity_type = Uuid::new_v4();
    let jurisdiction = Uuid::new_v4();
    let entity = Uuid::new_v4();
    let firm = Uuid::new_v4();
    sqlx::query("INSERT INTO jurisdiction(id,name,code) VALUES ($1,$2,$3)")
        .bind(jurisdiction)
        .bind(format!("Jurisdiction {slug}"))
        .bind(format!("J{}", &slug[..2.min(slug.len())]))
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO entity_type(id,name) VALUES ($1,$2)")
        .bind(entity_type)
        .bind(format!("Type {slug}"))
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO entity(id,name,entity_type_id,jurisdiction_id) VALUES ($1,$2,$3,$4)")
        .bind(entity)
        .bind(format!("Entity {slug}"))
        .bind(entity_type)
        .bind(jurisdiction)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO firm(id,name,slug,status,entity_id) VALUES ($1,$2,$3,'active',$4)")
        .bind(firm)
        .bind(format!("Firm {slug}"))
        .bind(slug)
        .bind(entity)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO brand(name,brand_key) VALUES ($1,$2) ON CONFLICT (brand_key) DO NOTHING",
    )
    .bind(format!("Brand {slug}"))
    .bind(slug)
    .execute(pg.pool())
    .await
    .unwrap();
    crate::test_support::seed_project_brand(pg, firm, slug).await;
    (firm, entity, jurisdiction)
}

async fn open_project(
    pg: &PostgresDb,
    firm: Uuid,
    entity: Uuid,
    jurisdiction: Uuid,
    brand: &str,
    code: &str,
) -> Uuid {
    projects::create_on(
        pg,
        &NewProject {
            code: code.into(),
            name: format!("Project {code}"),
            status: "open".into(),
            brand: brand.into(),
            entity_id: entity,
            firm_id: Some(firm),
            jurisdiction_id: Some(jurisdiction),
            ..NewProject::default()
        },
    )
    .await
    .unwrap()
    .id
}

async fn seed_person_with_alias(pg: &PostgresDb, name: &str, primary: &str, alias: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO person(id,name,email,role) VALUES ($1,$2,$3,'client')")
        .bind(id)
        .bind(name)
        .bind(primary)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO person_mailbox(id,person_id) VALUES ($1,$2)")
        .bind(alias)
        .bind(id)
        .execute(pg.pool())
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn syncs_open_project_persons_one_way_with_dry_run_preferred_email_and_closure() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let (firm, entity, jurisdiction) = seed_firm(&pg, "alpha").await;
    let project_a = open_project(&pg, firm, entity, jurisdiction, "alpha", "matter-a").await;
    let project_b = open_project(&pg, firm, entity, jurisdiction, "alpha", "matter-b").await;

    let client = seed_person_with_alias(
        &pg,
        "Synthetic Signer",
        "Primary@Example.Test",
        "alt@example.test",
    )
    .await;
    participation::add_on(&pg, project_a, client).await.unwrap();
    participation::add_on(&pg, project_b, client).await.unwrap();

    let book = FakeDocuSignAddressBook::default();

    // Dry run plans creation with preferred email marked first, without mutating provider or DB.
    let plan = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-alpha", &book, true)
        .await
        .unwrap();
    assert!(plan.dry_run);
    assert_eq!(plan.created, 1);
    assert_eq!(plan.changes[0].action, DocuSignContactAction::Create);
    assert_eq!(
        plan.changes[0].preferred_email.as_deref(),
        Some("primary@example.test")
    );
    assert_eq!(
        plan.changes[0].emails,
        vec![
            "primary@example.test".to_string(),
            "alt@example.test".to_string()
        ]
    );
    assert!(book.snapshot().is_empty());

    // Live sync creates contact and records link; repeat run is idempotent.
    let applied = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-alpha", &book, false)
        .await
        .unwrap();
    assert!(!applied.dry_run);
    assert_eq!(applied.created, 1);
    let contact_id = applied.changes[0].contact_id.clone().unwrap();
    let repeat = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-alpha", &book, false)
        .await
        .unwrap();
    assert_eq!(repeat.unchanged, 1);
    assert!(repeat.changes.is_empty());

    // Navigator is authoritative: an edit in DocuSign does not write back and is overwritten.
    book.seed(DocuSignContact {
        contact_id: contact_id.clone(),
        name: "Edited In DocuSign".into(),
        emails: vec!["alt@example.test".into(), "primary@example.test".into()],
    });
    let restored = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-alpha", &book, false)
        .await
        .unwrap();
    assert_eq!(restored.updated, 1);
    let stored = book.snapshot();
    assert_eq!(stored[0].name, "Synthetic Signer");
    assert_eq!(stored[0].emails[0], "primary@example.test");
    let nav_name: String = sqlx::query_scalar("SELECT name FROM person WHERE id=$1")
        .bind(client)
        .fetch_one(pg.pool())
        .await
        .unwrap();
    assert_eq!(nav_name, "Synthetic Signer");

    // Navigator update flows one way to DocuSign.
    sqlx::query("UPDATE person SET name='Renamed Signer' WHERE id=$1")
        .bind(client)
        .execute(pg.pool())
        .await
        .unwrap();
    let updated = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-alpha", &book, false)
        .await
        .unwrap();
    assert_eq!(updated.updated, 1);
    assert_eq!(book.snapshot()[0].name, "Renamed Signer");

    // Closing one of two open Projects keeps the contact; closing the last removes it.
    sqlx::query("UPDATE project SET status='closed' WHERE id=$1")
        .bind(project_a)
        .execute(pg.pool())
        .await
        .unwrap();
    let still_open = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-alpha", &book, false)
        .await
        .unwrap();
    assert_eq!(still_open.unchanged, 1);
    assert_eq!(book.snapshot().len(), 1);

    sqlx::query("UPDATE project SET status='closed' WHERE id=$1")
        .bind(project_b)
        .execute(pg.pool())
        .await
        .unwrap();
    let dry_remove = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-alpha", &book, true)
        .await
        .unwrap();
    assert_eq!(dry_remove.removed, 1);
    assert_eq!(book.snapshot().len(), 1);

    let removed = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-alpha", &book, false)
        .await
        .unwrap();
    assert_eq!(removed.removed, 1);
    assert!(book.snapshot().is_empty());
}

#[tokio::test]
async fn reports_existing_and_ambiguous_remote_matches_and_isolates_firms() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let (firm_a, entity_a, jur_a) = seed_firm(&pg, "firm-a").await;
    let (firm_b, entity_b, jur_b) = seed_firm(&pg, "firm-b").await;
    let proj_a = open_project(&pg, firm_a, entity_a, jur_a, "firm-a", "firm-a-open").await;
    let proj_b = open_project(&pg, firm_b, entity_b, jur_b, "firm-b", "firm-b-open").await;

    let [existing_person, ambiguous_person, retry_person, other_firm_person] = [
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    ];
    for (id, name, email) in [
        (existing_person, "Existing Match", "existing@example.test"),
        (ambiguous_person, "Ambiguous Match", "ambig@example.test"),
        (retry_person, "Retry Person", "retry@example.test"),
        (other_firm_person, "Firm B Person", "firmb@example.test"),
    ] {
        sqlx::query("INSERT INTO person(id,name,email,role) VALUES ($1,$2,$3,'client')")
            .bind(id)
            .bind(name)
            .bind(email)
            .execute(pg.pool())
            .await
            .unwrap();
    }
    for person in [existing_person, ambiguous_person, retry_person] {
        participation::add_on(&pg, proj_a, person).await.unwrap();
    }
    participation::add_on(&pg, proj_b, other_firm_person)
        .await
        .unwrap();

    // Seed a stale link for retry_person whose remote contact is missing (simulating retry).
    sqlx::query(
        "INSERT INTO docusign_contact(firm_id,docusign_account_id,person_id,contact_id) VALUES ($1,'acct-a',$2,'gone-1')",
    )
    .bind(firm_a)
    .bind(retry_person)
    .execute(pg.pool())
    .await
    .unwrap();

    let book_a = FakeDocuSignAddressBook::default();
    book_a.seed(DocuSignContact {
        contact_id: "remote-single".into(),
        name: "Auto Added".into(),
        emails: vec!["existing@example.test".into()],
    });
    book_a.seed(DocuSignContact {
        contact_id: "remote-dup-1".into(),
        name: "Dup One".into(),
        emails: vec!["ambig@example.test".into()],
    });
    book_a.seed(DocuSignContact {
        contact_id: "remote-dup-2".into(),
        name: "Dup Two".into(),
        emails: vec!["ambig@example.test".into()],
    });

    let report = docusign_contacts::sync_firm_contacts(&pg, firm_a, "acct-a", &book_a, false)
        .await
        .unwrap();
    assert_eq!(report.created, 1);
    assert_eq!(report.needs_review, 1);
    assert_eq!(report.ambiguous, 1);
    assert!(report
        .changes
        .iter()
        .all(|change| change.person_id != other_firm_person));
    let review = report
        .changes
        .iter()
        .find(|change| change.person_id == existing_person)
        .unwrap();
    assert_eq!(review.action, DocuSignContactAction::NeedsReview);
    assert_eq!(review.candidate_contact_ids, vec!["remote-single"]);
    let ambig = report
        .changes
        .iter()
        .find(|change| change.person_id == ambiguous_person)
        .unwrap();
    assert_eq!(ambig.action, DocuSignContactAction::Ambiguous);
    assert_eq!(
        ambig.candidate_contact_ids,
        vec!["remote-dup-1", "remote-dup-2"]
    );
    // Neither existing nor ambiguous was duplicated or overwritten; retry_person was recreated.
    assert_eq!(book_a.snapshot().len(), 4);
}

struct FailOnSecondCreate {
    inner: FakeDocuSignAddressBook,
    creates: std::sync::atomic::AtomicUsize,
    contact_appears: bool,
    error: fn(String) -> docusign_contacts::DocuSignContactsError,
}

#[async_trait::async_trait]
impl docusign_contacts::DocuSignAddressBook for FailOnSecondCreate {
    async fn list_contacts(
        &self,
    ) -> Result<Vec<DocuSignContact>, docusign_contacts::DocuSignContactsError> {
        self.inner.list_contacts().await
    }

    async fn create_contact(
        &self,
        name: &str,
        emails: &[String],
    ) -> Result<DocuSignContact, docusign_contacts::DocuSignContactsError> {
        let n = self
            .creates
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        if n == 2 {
            if self.contact_appears {
                self.inner.create_contact(name, emails).await?;
            }
            return Err((self.error)("injected second create failure".into()));
        }
        self.inner.create_contact(name, emails).await
    }

    async fn update_contact(
        &self,
        contact_id: &str,
        name: &str,
        emails: &[String],
    ) -> Result<DocuSignContact, docusign_contacts::DocuSignContactsError> {
        self.inner.update_contact(contact_id, name, emails).await
    }

    async fn delete_contact(
        &self,
        contact_id: &str,
    ) -> Result<(), docusign_contacts::DocuSignContactsError> {
        self.inner.delete_contact(contact_id).await
    }
}

#[tokio::test]
async fn partial_failure_persists_earlier_links_so_retry_finishes_cleanly() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let (firm, entity, jurisdiction) = seed_firm(&pg, "partial").await;
    let project = open_project(&pg, firm, entity, jurisdiction, "partial", "partial-open").await;

    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for (id, name, email) in [
        (first, "First Signer", "first@example.test"),
        (second, "Second Signer", "second@example.test"),
    ] {
        sqlx::query("INSERT INTO person(id,name,email,role) VALUES ($1,$2,$3,'client')")
            .bind(id)
            .bind(name)
            .bind(email)
            .execute(pg.pool())
            .await
            .unwrap();
        participation::add_on(&pg, project, id).await.unwrap();
    }

    let book = FailOnSecondCreate {
        inner: FakeDocuSignAddressBook::default(),
        creates: std::sync::atomic::AtomicUsize::new(0),
        contact_appears: false,
        error: docusign_contacts::DocuSignContactsError::Provider,
    };
    let err = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-partial", &book, false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("injected second create failure"));

    // The first link survived in docusign_contact despite the second create failing.
    let saved_links: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM docusign_contact WHERE firm_id = $1 AND docusign_account_id = 'acct-partial'",
    )
    .bind(firm)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(saved_links, 1);
    assert_eq!(book.inner.snapshot().len(), 1);

    // Retry finishes cleanly with no duplicate and no needs_review.
    let retry = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-partial", &book, false)
        .await
        .unwrap();
    assert_eq!(retry.unchanged, 1);
    assert_eq!(retry.created, 1);
    assert_eq!(retry.needs_review, 0);
    assert_eq!(book.inner.snapshot().len(), 2);
}

#[tokio::test]
async fn a_contact_whose_create_reply_was_lost_is_linked_and_later_removed() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let (firm, entity, jurisdiction) = seed_firm(&pg, "lost").await;
    let project = open_project(&pg, firm, entity, jurisdiction, "lost", "lost-open").await;
    for (name, email) in [
        ("First Signer", "first@example.test"),
        ("Second Signer", "second@example.test"),
    ] {
        let person = seed_person_with_alias(&pg, name, email, &format!("alias-{email}")).await;
        participation::add_on(&pg, project, person).await.unwrap();
    }
    let book = FailOnSecondCreate {
        inner: FakeDocuSignAddressBook::default(),
        creates: std::sync::atomic::AtomicUsize::new(0),
        contact_appears: true,
        error: docusign_contacts::DocuSignContactsError::ReplyLost,
    };

    let synced = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-lost", &book, false)
        .await
        .unwrap();
    assert_eq!(synced.created, 2);
    assert_eq!(book.inner.snapshot().len(), 2);

    sqlx::query("UPDATE project SET status = 'closed' WHERE id = $1")
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
    let closed = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-lost", &book, false)
        .await
        .unwrap();
    assert_eq!(closed.removed, 2);
    assert!(book.inner.snapshot().is_empty());
}

#[tokio::test]
async fn a_refused_create_never_claims_a_contact_someone_else_just_added() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let (firm, entity, jurisdiction) = seed_firm(&pg, "refused").await;
    let project = open_project(&pg, firm, entity, jurisdiction, "refused", "refused-open").await;
    for (name, email) in [
        ("First Signer", "first@example.test"),
        ("Second Signer", "second@example.test"),
    ] {
        let person = seed_person_with_alias(&pg, name, email, &format!("alias-{email}")).await;
        participation::add_on(&pg, project, person).await.unwrap();
    }
    let book = FailOnSecondCreate {
        inner: FakeDocuSignAddressBook::default(),
        creates: std::sync::atomic::AtomicUsize::new(0),
        contact_appears: true,
        error: docusign_contacts::DocuSignContactsError::Provider,
    };

    docusign_contacts::sync_firm_contacts(&pg, firm, "acct-refused", &book, false)
        .await
        .unwrap_err();
    let retry = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-refused", &book, false)
        .await
        .unwrap();
    assert_eq!((retry.unchanged, retry.needs_review), (1, 1));
}

#[tokio::test]
async fn merging_two_linked_persons_removes_the_dropped_docusign_contact() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let (firm, entity, jurisdiction) = seed_firm(&pg, "merge").await;
    let project = open_project(&pg, firm, entity, jurisdiction, "merge", "merge-open").await;

    let keep = Uuid::new_v4();
    let drop_person = Uuid::new_v4();
    for (id, name, email) in [
        (keep, "Kept Person", "kept@example.test"),
        (drop_person, "Dropped Person", "dropped@example.test"),
    ] {
        sqlx::query("INSERT INTO person(id,name,email,role) VALUES ($1,$2,$3,'client')")
            .bind(id)
            .bind(name)
            .bind(email)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO person_mailbox(id,person_id) VALUES ($1,$2)")
            .bind(email)
            .bind(id)
            .execute(pg.pool())
            .await
            .unwrap();
        participation::add_on(&pg, project, id).await.unwrap();
    }

    let book = FakeDocuSignAddressBook::default();
    let initial = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-merge", &book, false)
        .await
        .unwrap();
    assert_eq!(initial.created, 2);
    let dropped_contact_id = initial
        .changes
        .iter()
        .find(|change| change.person_id == drop_person)
        .unwrap()
        .contact_id
        .clone()
        .unwrap();

    super::people::merge_rows(&pg, keep, drop_person)
        .await
        .unwrap();

    // The next sync adds the merged alias and removes the dropped Person's contact.
    let after = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-merge", &book, false)
        .await
        .unwrap();
    assert_eq!((after.updated, after.removed), (1, 1));
    let remaining = book.snapshot();
    assert_eq!(remaining.len(), 1);
    assert_ne!(remaining[0].contact_id, dropped_contact_id);
}

#[tokio::test]
async fn deleting_a_synced_client_removes_their_contact_on_the_next_sync() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let (firm, entity, jurisdiction) = seed_firm(&pg, "deleted").await;
    let project = open_project(&pg, firm, entity, jurisdiction, "deleted", "deleted-open").await;
    let client = seed_person_with_alias(
        &pg,
        "Synthetic Signer",
        "primary@example.test",
        "alt@example.test",
    )
    .await;
    participation::add_on(&pg, project, client).await.unwrap();
    let book = FakeDocuSignAddressBook::default();
    docusign_contacts::sync_firm_contacts(&pg, firm, "acct-deleted", &book, false)
        .await
        .unwrap();
    assert_eq!(book.snapshot().len(), 1);

    for statement in [
        "DELETE FROM person_project_role WHERE person_id = $1",
        "DELETE FROM person_mailbox WHERE person_id = $1",
        "DELETE FROM person WHERE id = $1",
    ] {
        sqlx::query(statement)
            .bind(client)
            .execute(pg.pool())
            .await
            .unwrap();
    }
    let after = docusign_contacts::sync_firm_contacts(&pg, firm, "acct-deleted", &book, false)
        .await
        .unwrap();
    assert_eq!(after.removed, 1);
    assert!(book.snapshot().is_empty());
}

/// Lists slowly enough to outlast the session's idle-in-transaction limit,
/// then reports whether another session could take the sync lock.
struct SlowAddressBook {
    pg: PostgresDb,
    lock_key: String,
    lock_was_free: std::sync::Mutex<Option<bool>>,
}

#[async_trait::async_trait]
impl docusign_contacts::DocuSignAddressBook for SlowAddressBook {
    async fn list_contacts(
        &self,
    ) -> Result<Vec<DocuSignContact>, docusign_contacts::DocuSignContactsError> {
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let free: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock(hashtext('docusign_contacts'), hashtext($1))",
        )
        .bind(&self.lock_key)
        .fetch_one(self.pg.pool())
        .await
        .unwrap();
        *self.lock_was_free.lock().unwrap() = Some(free);
        Ok(Vec::new())
    }

    async fn create_contact(
        &self,
        _: &str,
        _: &[String],
    ) -> Result<DocuSignContact, docusign_contacts::DocuSignContactsError> {
        unreachable!("no Person participates in this Firm")
    }

    async fn update_contact(
        &self,
        _: &str,
        _: &str,
        _: &[String],
    ) -> Result<DocuSignContact, docusign_contacts::DocuSignContactsError> {
        unreachable!("no Person participates in this Firm")
    }

    async fn delete_contact(
        &self,
        _: &str,
    ) -> Result<(), docusign_contacts::DocuSignContactsError> {
        unreachable!("no Person participates in this Firm")
    }
}

#[tokio::test]
async fn a_slow_sync_keeps_its_lock_past_the_idle_transaction_limit() {
    let (options, database) = fresh_schema().await;
    let pg = PostgresDb::from_pool(
        sqlx::postgres::PgPoolOptions::new()
            .connect_with(
                options
                    .database(&database)
                    .options([("idle_in_transaction_session_timeout", "200")]),
            )
            .await
            .unwrap(),
    );
    let firm = Uuid::new_v4();
    let book = SlowAddressBook {
        pg: pg.clone(),
        lock_key: format!("{firm}:acct-slow"),
        lock_was_free: std::sync::Mutex::new(None),
    };
    docusign_contacts::sync_firm_contacts(&pg, firm, "acct-slow", &book, false)
        .await
        .unwrap();
    assert_eq!(*book.lock_was_free.lock().unwrap(), Some(false));
}
