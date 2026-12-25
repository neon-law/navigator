//! Synthetic fixtures for this crate's tests.
//!
//! Every test runs inside `store::test_support::with_postgres`, so the store
//! accessors answer from PostgreSQL. The Source handle the accessors still
//! take is one no engine answers: a test that reached `SurrealDB` would fail.
//! Identities come from `fake`, so no fixture names a person by hand.

use fake::faker::company::en::CompanyName;
use fake::faker::name::en::{FirstName, LastName};
use fake::Fake as _;
use std::sync::LazyLock;
use uuid::Uuid;

/// One generated matter name for the test process, so an assertion can name
/// what a fixture wrote.
pub static MATTER: LazyLock<String> = LazyLock::new(surname);
/// A second generated matter name, never equal to [`MATTER`].
pub static ESTATE: LazyLock<String> = LazyLock::new(|| format!("{} Estate", surname()));
/// One generated organization name for the test process.
pub static ORGANIZATION: LazyLock<String> = LazyLock::new(organization_name);

/// The Source handle: connected to nothing.
pub fn handle() -> store::application_store::ApplicationStore {
    store::test_support::uninitialized_store()
}

/// A generated full name.
pub fn person_name() -> String {
    format!(
        "{} {}",
        FirstName().fake::<String>(),
        LastName().fake::<String>()
    )
}

/// A generated surname, the usual short name of a matter.
pub fn surname() -> String {
    LastName().fake()
}

/// A generated organization name.
pub fn organization_name() -> String {
    CompanyName().fake()
}

/// A unique address on a reserved domain.
pub fn email() -> String {
    format!("{}@example.test", Uuid::new_v4().simple())
}

/// Register the compiled Brands, which opening a Project requires.
pub async fn seed_brands(db: &store::application_store::ApplicationStore) {
    store::test_support::seed_compiled_brands_postgres(db).await;
}

/// An Entity named `name` whose Entity Type and Jurisdiction rows exist.
pub async fn seed_entity_named(
    db: &store::application_store::ApplicationStore,
    name: &str,
) -> Uuid {
    let (entity_type_id, jurisdiction_id) = store::test_support::seed_entity_parents(db).await;
    store::entities::create(
        db,
        &store::entities::NewEntity {
            name: name.into(),
            entity_type_id,
            jurisdiction_id,
            phone: None,
            url: None,
            accounting_contact_id: None,
            firm_anchor_key: None,
        },
    )
    .await
    .expect("seed entity")
    .id
}

/// A Firm with its own Brand, one Project on it, and a lawyer who works there.
pub struct FirmMatter {
    pub db: store::application_store::ApplicationStore,
    pub pg: store::postgres::PostgresDb,
    pub firm: Uuid,
    pub project: Uuid,
    pub lawyer: Uuid,
    pub email: String,
}

pub async fn firm_matter() -> FirmMatter {
    let db = handle();
    seed_brands(&db).await;
    let brand = format!("firm{}", &Uuid::new_v4().simple().to_string()[..8]);
    let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, &brand).await;
    let project = store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic matter")
        .await
        .id;
    let email = email();
    let lawyer = store::persons::create(
        &db,
        &store::persons::NewPerson::with_role(
            "Synthetic Lawyer",
            email.clone(),
            store::persons::Role::Lawyer,
        ),
    )
    .await
    .unwrap()
    .id;
    let pg = db.postgres().await.unwrap();
    sqlx::query(
        "INSERT INTO person_firm_role (person_id, firm_id, membership) VALUES ($1, $2, 'lawyer')",
    )
    .bind(lawyer)
    .bind(firm)
    .execute(pg.pool())
    .await
    .unwrap();
    participate(&db, project, lawyer).await;
    FirmMatter {
        db,
        pg,
        firm,
        project,
        lawyer,
        email,
    }
}

/// Move the matter to the Brand this process publishes, owned by its Firm.
pub async fn wear_published_brand(matter: &FirmMatter) {
    let brand = views::brand::brand_key().as_str();
    for statement in [
        "INSERT INTO firm_brand (firm_id, brand_key) \
         SELECT firm_id, $2 FROM project WHERE id=$1 \
         ON CONFLICT (brand_key) DO UPDATE SET firm_id=EXCLUDED.firm_id",
        "UPDATE project SET brand=$2 WHERE id=$1",
    ] {
        sqlx::query(statement)
            .bind(matter.project)
            .bind(brand)
            .execute(matter.pg.pool())
            .await
            .unwrap();
    }
}

/// Make `person_id` a firm-side participant on `project_id`.
pub async fn participate(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
    person_id: Uuid,
) {
    store::participation::add_participant(
        db,
        &store::participation::AddParticipantCommand {
            project_id,
            person_id,
            dri: store::participation::DriRequest::Unchanged,
            actor: store::participation::DriActor::System,
        },
    )
    .await
    .unwrap();
}

/// A caller on a `ChatGPT` connection that has not yet been approved for a Project.
pub fn chatgpt_principal() -> crate::Principal {
    let mut principal = crate::Principal::new("sample@example.test");
    principal.chatgpt_connection = Some(crate::principal::ChatGptConnection {
        id: Uuid::new_v4(),
        origin: "https://navigator.example.test".into(),
        expires_at: chrono::Utc::now().timestamp() + 600,
    });
    principal
}
