//! Each firm member's Google Contacts hold the people on their open matters.
//!
//! A lawyer or clerk who participates in a Project gets a contact for every
//! other participant on each of their open Projects, so Google Voice and
//! Google Fi name the caller. One member's book is reconciled whole: a person
//! who is on none of the member's open matters any more is removed, which a
//! single-matter pass could not decide. Only contacts Navigator created are
//! touched ([`cloud::contacts::MANAGED_KEY`]).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use uuid::Uuid;

use cloud::contacts::{ContactBooks, ContactPhone, ContactsError, ManagedContact};

use crate::application_store::ApplicationStore;
use crate::persons::{Person, Role};
use crate::postgres::{participation, PostgresDb};

/// What one sync changed, in counts only: names and numbers stay inside it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct ContactSyncReport {
    pub members: usize,
    pub created: usize,
    pub updated: usize,
    pub removed: usize,
}

impl std::ops::AddAssign for ContactSyncReport {
    fn add_assign(&mut self, other: Self) {
        self.members += other.members;
        self.created += other.created;
        self.updated += other.updated;
        self.removed += other.removed;
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ContactSyncError {
    #[error("contacts: {0}")]
    Contacts(#[from] ContactsError),
    #[error("provider did not retain the requested contact changes")]
    NotVerified,
    #[error("contact book reconciliation timed out")]
    TimedOut,
    #[error("database: {0}")]
    Db(String),
}

fn db(error: impl std::fmt::Display) -> ContactSyncError {
    ContactSyncError::Db(error.to_string())
}

/// Reconcile the book of every firm-side participant on `project_id`.
///
/// # Errors
/// A store or provider failure; members already synced stay synced.
pub async fn sync_project_members(
    _application_store: &ApplicationStore,
    project_id: Uuid,
    books: &dyn ContactBooks,
) -> Result<ContactSyncReport, ContactSyncError> {
    let pg = crate::persons::postgres_authority().await.map_err(db)?;
    sync_project_members_postgres(&pg, project_id, books).await
}

/// Reconcile one Project using an explicit PostgreSQL authority.
///
/// # Errors
/// A store or provider failure.
#[cfg(test)]
pub(crate) async fn sync_project_members_with_postgres(
    pg: &PostgresDb,
    project_id: Uuid,
    books: &dyn ContactBooks,
) -> Result<ContactSyncReport, ContactSyncError> {
    sync_project_members_postgres(pg, project_id, books).await
}

async fn sync_project_members_postgres(
    pg: &PostgresDb,
    project_id: Uuid,
    books: &dyn ContactBooks,
) -> Result<ContactSyncReport, ContactSyncError> {
    let candidates = member_candidates(pg, Some(project_id)).await?;
    let mut report = ContactSyncReport::default();
    for member in candidates {
        report += sync_member_by_id(pg, member, books).await?;
    }
    Ok(report)
}

/// IDs of current Firm-side members with Project participation. Closed Projects
/// remain candidates so the final closed matter can be removed from a book.
pub async fn member_candidates(
    pg: &PostgresDb,
    project_id: Option<Uuid>,
) -> Result<Vec<Uuid>, ContactSyncError> {
    sqlx::query_scalar(
        "SELECT DISTINCT p.id FROM person p
         JOIN person_project_role r ON r.person_id = p.id
         WHERE p.role IN ('clerk', 'lawyer', 'admin', 'owner')
           AND r.participation IN ('clerk', 'lawyer', 'admin', 'owner')
           AND btrim(p.email) <> ''
           AND ($1::uuid IS NULL OR r.project_id = $1)
         ORDER BY p.id",
    )
    .bind(project_id)
    .fetch_all(pg.pool())
    .await
    .map_err(db)
}

/// Reconcile one member against current Navigator records. Both manual setup
/// and DBOS use the same PostgreSQL write lock before reading desired state.
pub async fn sync_member_by_id(
    pg: &PostgresDb,
    member_id: Uuid,
    books: &dyn ContactBooks,
) -> Result<ContactSyncReport, ContactSyncError> {
    tokio::time::timeout(Duration::from_secs(120), async {
        let mut lane = pg.pool().begin().await.map_err(db)?;
        sqlx::query("SET LOCAL lock_timeout = '5s'")
            .execute(&mut *lane)
            .await
            .map_err(db)?;
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtext('member_contacts'), hashtext($1::text))",
        )
        .bind(member_id)
        .execute(&mut *lane)
        .await
        .map_err(db)?;

        let Some(member) = crate::postgres::people::by_id(pg, member_id)
            .await
            .map_err(db)?
            .filter(|person| person.role != Role::Client && !person.email.trim().is_empty())
        else {
            return Ok(ContactSyncReport::default());
        };
        let wanted = wanted_contacts_postgres(pg, member.id).await?;
        let report = reconcile(&member, wanted, books).await?;
        lane.commit().await.map_err(db)?;
        Ok(report)
    })
    .await
    .map_err(|_| ContactSyncError::TimedOut)?
}

fn map_contacts(error: ContactsError) -> ContactSyncError {
    if matches!(error, ContactsError::NotVerified) {
        ContactSyncError::NotVerified
    } else {
        ContactSyncError::Contacts(error)
    }
}

fn person_from_projection(id: Uuid, name: String, email: String, role: &str) -> Person {
    Person {
        id,
        name,
        given_name: None,
        family_name: None,
        middle_name: None,
        email,
        oidc_subject: None,
        microsoft_subject: None,
        apple_subject: None,
        role: Role::parse(role).unwrap_or(Role::Client),
        title: None,
        phone: None,
        accounting_contact_id: None,
        profile_image_url: None,
        linkedin_url: None,
        email_confirmed: false,
        attorney_email: None,
        inserted_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    }
}

async fn reconcile(
    member: &Person,
    wanted: BTreeMap<String, ManagedContact>,
    books: &dyn ContactBooks,
) -> Result<ContactSyncReport, ContactSyncError> {
    let book = books.book(member.email.trim()).await?;
    let mut report = ContactSyncReport {
        members: 1,
        ..Default::default()
    };
    let mut held = BTreeSet::new();
    for stored in book.managed_contacts().await? {
        match wanted.get(&stored.contact.person_id) {
            Some(_) if !held.insert(stored.contact.person_id.clone()) => {
                book.delete_contact(&stored).await.map_err(map_contacts)?;
                report.removed += 1;
            }
            Some(contact) if same(contact, &stored.contact) => {}
            Some(contact) => {
                book.update_contact(&stored, contact)
                    .await
                    .map_err(map_contacts)?;
                report.updated += 1;
            }
            None => {
                book.delete_contact(&stored).await.map_err(map_contacts)?;
                report.removed += 1;
            }
        }
    }
    for (id, contact) in &wanted {
        if !held.contains(id) {
            book.create_contact(contact).await.map_err(map_contacts)?;
            report.created += 1;
        }
    }
    Ok(report)
}

async fn wanted_contacts_postgres(
    pg: &PostgresDb,
    member_id: Uuid,
) -> Result<BTreeMap<String, ManagedContact>, ContactSyncError> {
    let projects = sqlx::query_scalar(
        "SELECT p.id FROM project p JOIN person_project_role r ON r.project_id = p.id
         WHERE r.person_id = $1 AND p.status = 'open'
           AND r.participation IN ('clerk', 'lawyer', 'admin', 'owner')",
    )
    .bind(member_id)
    .fetch_all(pg.pool())
    .await
    .map_err(db)?;
    let people = participation::contacts_for_projects_on(pg, &projects)
        .await
        .map_err(db)?;
    let mut wanted = BTreeMap::new();
    for (person_id, name, email, role) in people {
        if person_id == member_id {
            continue;
        }
        let person = person_from_projection(person_id, name, email, &role);
        wanted.insert(person.id.to_string(), contact_for_person(pg, person).await?);
    }
    Ok(wanted)
}

async fn contact_for_person(
    pg: &PostgresDb,
    person: Person,
) -> Result<ManagedContact, ContactSyncError> {
    let phones = crate::person_phones::list_phones_on(pg, person.id)
        .await
        .map_err(db)?
        .into_iter()
        .map(|phone| ContactPhone {
            value: phone.e164,
            label: phone.label.as_str().to_string(),
        })
        .collect();
    let mut emails = BTreeSet::new();
    let primary = person.email.trim().to_lowercase();
    if !primary.is_empty() {
        emails.insert(primary);
    }
    emails.extend(
        crate::postgres::people::aliases(pg, person.id)
            .await
            .map_err(db)?,
    );
    Ok(ManagedContact {
        person_id: person.id.to_string(),
        name: person.name,
        emails: emails.into_iter().collect(),
        phones,
    })
}

/// Equal up to phone order, which the People API does not promise to keep.
fn same(left: &ManagedContact, right: &ManagedContact) -> bool {
    let emails = |contact: &ManagedContact| contact.emails.iter().cloned().collect::<BTreeSet<_>>();
    let phones = |contact: &ManagedContact| contact.phones.iter().cloned().collect::<BTreeSet<_>>();
    left.name == right.name && emails(left) == emails(right) && phones(left) == phones(right)
}
