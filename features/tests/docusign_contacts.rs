//! Cucumber runner for `features/docusign_contacts.feature` (LAW-427).

#![allow(clippy::unused_async)]

use std::path::Path;

use cucumber::{given, then, when, World};
use store::application_store::ApplicationStore;
use store::docusign_contacts::{
    self, DocuSignContact, DocuSignContactAction, DocuSignContactSyncReport,
    FakeDocuSignAddressBook,
};
use store::persons::{self, NewPerson, PersonEdit, Role};
use store::postgres::PostgresDb;
use store::projects::{self, ClosureReason, Transition};
use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm};
use uuid::Uuid;

#[derive(Debug, Default, World)]
struct ContactsWorld {
    firm_a: Uuid,
    project_a1: Uuid,
    project_a2: Uuid,
    person_a: Uuid,
    other_firm_person: Uuid,
    book: FakeDocuSignAddressBook,
    last_report: Option<DocuSignContactSyncReport>,
}

async fn db_pair() -> (ApplicationStore, PostgresDb) {
    let pg = PostgresDb::application()
        .await
        .expect("required PostgreSQL application fixture");
    let db = ApplicationStore::from(pg.clone());
    (db, pg)
}

#[given("a synthetic Firm with two open Projects and a participating Person with an alias")]
async fn seed_open_projects_and_person(world: &mut ContactsWorld) {
    let (db, _pg) = db_pair().await;
    let suffix = Uuid::now_v7().simple().to_string();
    let (firm, _admin) = seed_firm_with_new_brand(&db, &format!("bdd-{suffix}")).await;
    let p1 = seed_project_on_firm(&db, Some(firm), &format!("BDD Open One {suffix}")).await;
    let p2 = seed_project_on_firm(&db, Some(firm), &format!("BDD Open Two {suffix}")).await;
    let person = persons::create(
        &db,
        &NewPerson::with_role(
            "Synthetic Client",
            format!("Primary-{suffix}@Example.Test"),
            Role::Client,
        ),
    )
    .await
    .unwrap();
    persons::add_alias(&db, person.id, &format!("alias-{suffix}@example.test"))
        .await
        .unwrap();
    projects::add_participation(&db, p1.id, person.id, "client")
        .await
        .unwrap();
    projects::add_participation(&db, p2.id, person.id, "client")
        .await
        .unwrap();
    world.firm_a = firm;
    world.project_a1 = p1.id;
    world.project_a2 = p2.id;
    world.person_a = person.id;
}

#[when("a dry-run DocuSign contact sync runs for the Firm")]
async fn run_dry_sync(world: &mut ContactsWorld) {
    let (_db, pg) = db_pair().await;
    world.last_report = Some(
        docusign_contacts::sync_firm_contacts(&pg, world.firm_a, "acct-bdd", &world.book, true)
            .await
            .unwrap(),
    );
}

#[then(
    "the sync report plans 1 create with the primary email marked preferred and writes nothing remotely"
)]
async fn assert_dry_run(world: &mut ContactsWorld) {
    let report = world.last_report.as_ref().unwrap();
    assert!(report.dry_run);
    assert_eq!(report.created, 1);
    let change = report
        .changes
        .iter()
        .find(|change| change.person_id == world.person_a)
        .unwrap();
    assert_eq!(change.action, DocuSignContactAction::Create);
    assert!(change
        .preferred_email
        .as_deref()
        .unwrap()
        .starts_with("primary-"));
    assert_eq!(change.emails.len(), 2);
    assert_eq!(change.emails[0], change.preferred_email.clone().unwrap());
    assert!(change.emails[1].starts_with("alias-"));
    assert!(world.book.snapshot().is_empty());
}

#[when("a live DocuSign contact sync runs for the Firm")]
#[when("a live DocuSign contact sync runs for Firm A")]
async fn run_live_sync(world: &mut ContactsWorld) {
    let (_db, pg) = db_pair().await;
    world.last_report = Some(
        docusign_contacts::sync_firm_contacts(&pg, world.firm_a, "acct-bdd", &world.book, false)
            .await
            .unwrap(),
    );
}

#[then("the Firm's DocuSign address book holds 1 contact with the primary email first")]
async fn assert_one_contact_preferred_first(world: &mut ContactsWorld) {
    let contacts = world.book.snapshot();
    assert_eq!(contacts.len(), 1);
    assert!(contacts[0].emails[0].starts_with("primary-"));
}

#[when("the contact is edited directly in DocuSign")]
async fn edit_in_docusign(world: &mut ContactsWorld) {
    let contact = world.book.snapshot().remove(0);
    let mut reversed = contact.emails.clone();
    reversed.reverse();
    world.book.seed(DocuSignContact {
        contact_id: contact.contact_id,
        name: "DocuSign Drift".into(),
        emails: reversed,
    });
}

#[then("Navigator's Person record is unchanged and DocuSign is restored from Navigator")]
async fn assert_navigator_wins(world: &mut ContactsWorld) {
    let (db, _pg) = db_pair().await;
    let person = persons::find_by_id(&db, world.person_a)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(person.name, "Synthetic Client");
    let contacts = world.book.snapshot();
    assert_eq!(contacts[0].name, "Synthetic Client");
    assert!(contacts[0].emails[0].starts_with("primary-"));
}

#[when("the Person is renamed in Navigator")]
async fn rename_in_navigator(world: &mut ContactsWorld) {
    let (db, _pg) = db_pair().await;
    persons::edit(
        &db,
        world.person_a,
        &PersonEdit {
            name: Some("Updated Client".into()),
            ..PersonEdit::default()
        },
    )
    .await
    .unwrap();
}

#[then("the DocuSign contact carries the updated Navigator name")]
async fn assert_updated_name(world: &mut ContactsWorld) {
    assert_eq!(world.book.snapshot()[0].name, "Updated Client");
}

#[when("both open Projects are closed")]
async fn close_projects(world: &mut ContactsWorld) {
    let (db, _pg) = db_pair().await;
    for project in [world.project_a1, world.project_a2] {
        store::test_support::seed_signed_onboarding(&db, project, world.person_a).await;
        projects::transition_project_with_reason(
            &db,
            project,
            Transition::Close,
            Some(ClosureReason::EngagementCompleted),
            None,
        )
        .await
        .unwrap();
    }
}

#[then("the Firm's DocuSign address book holds 0 contacts")]
async fn assert_zero_contacts(world: &mut ContactsWorld) {
    assert!(world.book.snapshot().is_empty());
}

#[given("two synthetic Firms where Firm A has existing and ambiguous remote DocuSign contacts")]
async fn seed_two_firms(world: &mut ContactsWorld) {
    let (db, _pg) = db_pair().await;
    let suffix = Uuid::now_v7().simple().to_string();
    let (firm_a, _) = seed_firm_with_new_brand(&db, &format!("bdd-fa-{suffix}")).await;
    let (firm_b, _) = seed_firm_with_new_brand(&db, &format!("bdd-fb-{suffix}")).await;
    let proj_a = seed_project_on_firm(&db, Some(firm_a), &format!("BDD Firm A {suffix}")).await;
    let proj_b = seed_project_on_firm(&db, Some(firm_b), &format!("BDD Firm B {suffix}")).await;

    let exist_email = format!("exist-{suffix}@example.test");
    let dup_email = format!("dup-{suffix}@example.test");
    let other_email = format!("other-{suffix}@example.test");

    let existing = persons::create(
        &db,
        &NewPerson::with_role("Existing Person", &exist_email, Role::Client),
    )
    .await
    .unwrap();
    let ambiguous = persons::create(
        &db,
        &NewPerson::with_role("Ambiguous Person", &dup_email, Role::Client),
    )
    .await
    .unwrap();
    let other = persons::create(
        &db,
        &NewPerson::with_role("Firm B Person", &other_email, Role::Client),
    )
    .await
    .unwrap();

    projects::add_participation(&db, proj_a.id, existing.id, "client")
        .await
        .unwrap();
    projects::add_participation(&db, proj_a.id, ambiguous.id, "client")
        .await
        .unwrap();
    projects::add_participation(&db, proj_b.id, other.id, "client")
        .await
        .unwrap();

    world.book.seed(DocuSignContact {
        contact_id: "existing-remote".into(),
        name: "Preexisting".into(),
        emails: vec![exist_email],
    });
    world.book.seed(DocuSignContact {
        contact_id: "dup-remote-1".into(),
        name: "Dup 1".into(),
        emails: vec![dup_email.clone()],
    });
    world.book.seed(DocuSignContact {
        contact_id: "dup-remote-2".into(),
        name: "Dup 2".into(),
        emails: vec![dup_email],
    });

    world.firm_a = firm_a;
    world.other_firm_person = other.id;
}

#[then("the sync report flags 1 needs_review, 1 ambiguous, and excludes Firm B's Person")]
async fn assert_review_ambiguous_isolation(world: &mut ContactsWorld) {
    let report = world.last_report.as_ref().unwrap();
    assert_eq!(report.needs_review, 1);
    assert_eq!(report.ambiguous, 1);
    assert!(report
        .changes
        .iter()
        .all(|change| change.person_id != world.other_firm_person));
}

#[tokio::main]
async fn main() {
    let feature =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/features/docusign_contacts.feature");
    store::test_support::with_native_application_fixture(|_db, _pg| async move {
        ContactsWorld::cucumber()
            .max_concurrent_scenarios(1)
            .fail_on_skipped()
            .run_and_exit(feature)
            .await;
    })
    .await;
}
