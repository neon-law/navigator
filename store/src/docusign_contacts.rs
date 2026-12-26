//! One-way reconciliation of a Firm's open-Project Persons into its DocuSign
//! address book.
//!
//! Navigator is the source of truth: every active Person participating in an
//! open Project owned by the Firm is mirrored to that Firm's DocuSign account
//! with their primary email placed first as the preferred address and any
//! `person_mailbox` aliases listed after it. Matter metadata, documents, and
//! other CRM fields never leave Navigator.
//!
//! Linked entries are tracked in `docusign_contact` per `(firm_id,
//! docusign_account_id, person_id)`. Unbound remote contacts that match by
//! email are reported for review or marked ambiguous instead of being silently
//! merged or duplicated.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// One entry in a Firm's DocuSign address book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocuSignContact {
    pub contact_id: String,
    pub name: String,
    pub emails: Vec<String>,
}

/// What a Firm's DocuSign address book should hold for one Navigator Person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesiredDocuSignContact {
    pub person_id: Uuid,
    pub name: String,
    pub preferred_email: String,
    pub emails: Vec<String>,
}

/// Planned or applied outcome for one Person during reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocuSignContactAction {
    Create,
    Update,
    Remove,
    NeedsReview,
    Ambiguous,
    Unchanged,
}

/// One planned or applied change in a sync report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocuSignContactChange {
    pub person_id: Uuid,
    pub action: DocuSignContactAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_email: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emails: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_contact_ids: Vec<String>,
}

/// Summary and per-contact plan for one DocuSign address book sync.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocuSignContactSyncReport {
    pub dry_run: bool,
    pub created: usize,
    pub updated: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub needs_review: usize,
    pub ambiguous: usize,
    pub changes: Vec<DocuSignContactChange>,
}

#[derive(Debug, thiserror::Error)]
pub enum DocuSignContactsError {
    #[error("docusign contacts provider: {0}")]
    Provider(String),
    /// The request was sent, but its outcome is unknown.
    #[error("docusign contacts provider sent no usable reply: {0}")]
    ReplyLost(String),
    #[error("database: {0}")]
    Db(String),
}

fn db_err(error: impl std::fmt::Display) -> DocuSignContactsError {
    DocuSignContactsError::Db(error.to_string())
}

/// Provider seam for a Firm's DocuSign Contacts API.
#[async_trait]
pub trait DocuSignAddressBook: Send + Sync {
    async fn list_contacts(&self) -> Result<Vec<DocuSignContact>, DocuSignContactsError>;
    async fn create_contact(
        &self,
        name: &str,
        emails: &[String],
    ) -> Result<DocuSignContact, DocuSignContactsError>;
    async fn update_contact(
        &self,
        contact_id: &str,
        name: &str,
        emails: &[String],
    ) -> Result<DocuSignContact, DocuSignContactsError>;
    async fn delete_contact(&self, contact_id: &str) -> Result<(), DocuSignContactsError>;
}

/// In-memory mock DocuSign address book for synthetic tests.
#[derive(Debug, Default)]
pub struct FakeDocuSignAddressBook {
    state: Mutex<(u64, BTreeMap<String, DocuSignContact>)>,
}

impl FakeDocuSignAddressBook {
    /// Seed an existing remote contact (e.g., an unbound recipient added by DocuSign).
    pub fn seed(&self, contact: DocuSignContact) {
        let mut guard = self.state.lock().expect("fake address book lock");
        guard.1.insert(contact.contact_id.clone(), contact);
    }

    /// Snapshot every remote contact currently stored in the fake book.
    pub fn snapshot(&self) -> Vec<DocuSignContact> {
        let guard = self.state.lock().expect("fake address book lock");
        guard.1.values().cloned().collect()
    }
}

#[async_trait]
impl DocuSignAddressBook for FakeDocuSignAddressBook {
    async fn list_contacts(&self) -> Result<Vec<DocuSignContact>, DocuSignContactsError> {
        Ok(self.snapshot())
    }

    async fn create_contact(
        &self,
        name: &str,
        emails: &[String],
    ) -> Result<DocuSignContact, DocuSignContactsError> {
        let mut guard = self.state.lock().expect("fake address book lock");
        guard.0 += 1;
        let contact_id = format!("ds-contact-{}", guard.0);
        let contact = DocuSignContact {
            contact_id: contact_id.clone(),
            name: name.to_owned(),
            emails: emails.to_vec(),
        };
        guard.1.insert(contact_id, contact.clone());
        Ok(contact)
    }

    async fn update_contact(
        &self,
        contact_id: &str,
        name: &str,
        emails: &[String],
    ) -> Result<DocuSignContact, DocuSignContactsError> {
        let mut guard = self.state.lock().expect("fake address book lock");
        let contact = DocuSignContact {
            contact_id: contact_id.to_owned(),
            name: name.to_owned(),
            emails: emails.to_vec(),
        };
        guard.1.insert(contact_id.to_owned(), contact.clone());
        Ok(contact)
    }

    async fn delete_contact(&self, contact_id: &str) -> Result<(), DocuSignContactsError> {
        let mut guard = self.state.lock().expect("fake address book lock");
        guard.1.remove(contact_id);
        Ok(())
    }
}

/// Active Persons participating in at least one open Project owned by `firm_id`.
///
/// Each Person's normalized primary email is placed first as `preferred_email`,
/// followed by any sorted distinct `person_mailbox` aliases.
pub async fn desired_contacts(
    pg: &PostgresDb,
    firm_id: Uuid,
) -> Result<Vec<DesiredDocuSignContact>, DocuSignContactsError> {
    let rows = sqlx::query(
        "SELECT DISTINCT p.id, p.name, p.email
         FROM person p
         JOIN person_project_role r ON r.person_id = p.id
         JOIN project pr ON pr.id = r.project_id
         WHERE pr.firm_id = $1
           AND pr.status = 'open'
           AND p.deactivated_at IS NULL
           AND btrim(p.email) <> ''
         ORDER BY p.id",
    )
    .bind(firm_id)
    .fetch_all(pg.pool())
    .await
    .map_err(db_err)?;

    let mut desired = Vec::with_capacity(rows.len());
    for row in rows {
        let person_id: Uuid = row.try_get("id").map_err(db_err)?;
        let name: String = row.try_get("name").map_err(db_err)?;
        let raw_email: String = row.try_get("email").map_err(db_err)?;
        let preferred_email = raw_email.trim().to_lowercase();
        let aliases = crate::postgres::people::aliases(pg, person_id)
            .await
            .map_err(db_err)?;
        let mut extras = BTreeSet::new();
        for alias in aliases {
            let normalized = alias.trim().to_lowercase();
            if !normalized.is_empty() && normalized != preferred_email {
                extras.insert(normalized);
            }
        }
        let mut emails = Vec::with_capacity(1 + extras.len());
        emails.push(preferred_email.clone());
        emails.extend(extras);
        desired.push(DesiredDocuSignContact {
            person_id,
            name,
            preferred_email,
            emails,
        });
    }
    Ok(desired)
}

/// Reconcile a Firm's DocuSign address book one way from Navigator.
///
/// When `dry_run` is `true`, no provider writes and no database writes happen;
/// the returned report lists every planned action.
///
/// Holds an advisory lock scoped to `(firm_id, account_id)` for the duration of
/// the run while committing each link row immediately after its provider write
/// succeeds, so a partial failure never rolls back already-created contacts.
pub async fn sync_firm_contacts(
    pg: &PostgresDb,
    firm_id: Uuid,
    account_id: &str,
    book: &dyn DocuSignAddressBook,
    dry_run: bool,
) -> Result<DocuSignContactSyncReport, DocuSignContactsError> {
    let mut lock_tx = pg.pool().begin().await.map_err(db_err)?;
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *lock_tx)
        .await
        .map_err(db_err)?;
    // The lock connection sits idle between provider calls, each bounded by its own timeout.
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout = 0")
        .execute(&mut *lock_tx)
        .await
        .map_err(db_err)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('docusign_contacts'), hashtext($1))")
        .bind(format!("{firm_id}:{account_id}"))
        .execute(&mut *lock_tx)
        .await
        .map_err(db_err)?;

    let desired = desired_contacts(pg, firm_id).await?;
    let linked_rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT person_id, contact_id FROM docusign_contact
         WHERE firm_id = $1 AND docusign_account_id = $2
         ORDER BY person_id",
    )
    .bind(firm_id)
    .bind(account_id)
    .fetch_all(pg.pool())
    .await
    .map_err(db_err)?;

    let linked: BTreeMap<Uuid, String> = linked_rows.into_iter().collect();
    let linked_contact_ids: BTreeSet<&str> = linked.values().map(String::as_str).collect();
    let remote_list = book.list_contacts().await?;
    let remote_by_id: BTreeMap<&str, &DocuSignContact> = remote_list
        .iter()
        .map(|contact| (contact.contact_id.as_str(), contact))
        .collect();

    let mut report = DocuSignContactSyncReport {
        dry_run,
        ..Default::default()
    };
    let mut desired_ids = BTreeSet::new();

    for contact in desired {
        desired_ids.insert(contact.person_id);
        if let Some(contact_id) = linked.get(&contact.person_id) {
            if let Some(stored) = remote_by_id.get(contact_id.as_str()) {
                reconcile_linked(
                    pg,
                    firm_id,
                    account_id,
                    book,
                    dry_run,
                    contact_id,
                    stored,
                    contact,
                    &remote_list,
                    &linked_contact_ids,
                    &mut report,
                )
                .await?;
                continue;
            }
        }
        reconcile_unbound(
            pg,
            firm_id,
            account_id,
            book,
            dry_run,
            contact,
            &remote_list,
            &linked_contact_ids,
            &mut report,
        )
        .await?;
    }

    remove_stale_links(
        pg,
        firm_id,
        account_id,
        book,
        dry_run,
        &linked,
        &desired_ids,
        &remote_by_id,
        &mut report,
    )
    .await?;

    drop(lock_tx);
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_linked(
    pg: &PostgresDb,
    firm_id: Uuid,
    account_id: &str,
    book: &dyn DocuSignAddressBook,
    dry_run: bool,
    contact_id: &str,
    stored: &DocuSignContact,
    contact: DesiredDocuSignContact,
    remote_list: &[DocuSignContact],
    linked_contact_ids: &BTreeSet<&str>,
    report: &mut DocuSignContactSyncReport,
) -> Result<(), DocuSignContactsError> {
    if matches_desired(stored, &contact) {
        report.unchanged += 1;
    } else {
        if !dry_run {
            book.update_contact(contact_id, &contact.name, &contact.emails)
                .await?;
            touch_link(pg, firm_id, account_id, contact.person_id, contact_id).await?;
        }
        report.updated += 1;
        report.changes.push(DocuSignContactChange {
            person_id: contact.person_id,
            action: DocuSignContactAction::Update,
            name: Some(contact.name.clone()),
            preferred_email: Some(contact.preferred_email.clone()),
            emails: contact.emails.clone(),
            contact_id: Some(contact_id.to_owned()),
            candidate_contact_ids: Vec::new(),
        });
    }
    let extra_unlinked =
        matching_unlinked_contacts(remote_list, linked_contact_ids, &contact.emails);
    if !extra_unlinked.is_empty() {
        report.needs_review += 1;
        report.changes.push(DocuSignContactChange {
            person_id: contact.person_id,
            action: DocuSignContactAction::NeedsReview,
            name: Some(contact.name),
            preferred_email: Some(contact.preferred_email),
            emails: contact.emails,
            contact_id: Some(contact_id.to_owned()),
            candidate_contact_ids: extra_unlinked,
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn remove_stale_links(
    pg: &PostgresDb,
    firm_id: Uuid,
    account_id: &str,
    book: &dyn DocuSignAddressBook,
    dry_run: bool,
    linked: &BTreeMap<Uuid, String>,
    desired_ids: &BTreeSet<Uuid>,
    remote_by_id: &BTreeMap<&str, &DocuSignContact>,
    report: &mut DocuSignContactSyncReport,
) -> Result<(), DocuSignContactsError> {
    for (person_id, contact_id) in linked {
        if desired_ids.contains(person_id) {
            continue;
        }
        if !dry_run {
            if remote_by_id.contains_key(contact_id.as_str()) {
                book.delete_contact(contact_id).await?;
            }
            sqlx::query(
                "DELETE FROM docusign_contact
                 WHERE firm_id = $1 AND docusign_account_id = $2 AND person_id = $3",
            )
            .bind(firm_id)
            .bind(account_id)
            .bind(person_id)
            .execute(pg.pool())
            .await
            .map_err(db_err)?;
        }
        report.removed += 1;
        report.changes.push(DocuSignContactChange {
            person_id: *person_id,
            action: DocuSignContactAction::Remove,
            name: None,
            preferred_email: None,
            emails: Vec::new(),
            contact_id: Some(contact_id.clone()),
            candidate_contact_ids: Vec::new(),
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_unbound(
    pg: &PostgresDb,
    firm_id: Uuid,
    account_id: &str,
    book: &dyn DocuSignAddressBook,
    dry_run: bool,
    contact: DesiredDocuSignContact,
    remote_list: &[DocuSignContact],
    linked_contact_ids: &BTreeSet<&str>,
    report: &mut DocuSignContactSyncReport,
) -> Result<(), DocuSignContactsError> {
    let matches = matching_unlinked_contacts(remote_list, linked_contact_ids, &contact.emails);
    match matches.len() {
        0 => {
            let contact_id = if dry_run {
                None
            } else {
                let created = create_or_recover(book, &contact, remote_list).await?;
                touch_link(
                    pg,
                    firm_id,
                    account_id,
                    contact.person_id,
                    &created.contact_id,
                )
                .await?;
                Some(created.contact_id)
            };
            report.created += 1;
            report.changes.push(DocuSignContactChange {
                person_id: contact.person_id,
                action: DocuSignContactAction::Create,
                name: Some(contact.name),
                preferred_email: Some(contact.preferred_email),
                emails: contact.emails,
                contact_id,
                candidate_contact_ids: Vec::new(),
            });
        }
        1 => {
            report.needs_review += 1;
            report.changes.push(DocuSignContactChange {
                person_id: contact.person_id,
                action: DocuSignContactAction::NeedsReview,
                name: Some(contact.name),
                preferred_email: Some(contact.preferred_email),
                emails: contact.emails,
                contact_id: None,
                candidate_contact_ids: matches,
            });
        }
        _ => {
            report.ambiguous += 1;
            report.changes.push(DocuSignContactChange {
                person_id: contact.person_id,
                action: DocuSignContactAction::Ambiguous,
                name: Some(contact.name),
                preferred_email: Some(contact.preferred_email),
                emails: contact.emails,
                contact_id: None,
                candidate_contact_ids: matches,
            });
        }
    }
    Ok(())
}

/// Create a contact, or find it again when `DocuSign` created it but its reply was lost.
async fn create_or_recover(
    book: &dyn DocuSignAddressBook,
    contact: &DesiredDocuSignContact,
    listed_before: &[DocuSignContact],
) -> Result<DocuSignContact, DocuSignContactsError> {
    let error = match book.create_contact(&contact.name, &contact.emails).await {
        Err(error @ DocuSignContactsError::ReplyLost(_)) => error,
        settled => return settled,
    };
    let listed = book.list_contacts().await.unwrap_or_default();
    let mut added = listed.into_iter().filter(|remote| {
        matches_desired(remote, contact)
            && !listed_before
                .iter()
                .any(|before| before.contact_id == remote.contact_id)
    });
    match (added.next(), added.next()) {
        (Some(created), None) => Ok(created),
        _ => Err(error),
    }
}

async fn touch_link(
    pg: &PostgresDb,
    firm_id: Uuid,
    account_id: &str,
    person_id: Uuid,
    contact_id: &str,
) -> Result<(), DocuSignContactsError> {
    let contact_id = contact_id.trim();
    if contact_id.is_empty() {
        return Err(DocuSignContactsError::Provider(
            "docusign contact response omitted contact_id".into(),
        ));
    }
    sqlx::query(
        "INSERT INTO docusign_contact (firm_id, docusign_account_id, person_id, contact_id)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (firm_id, docusign_account_id, person_id)
         DO UPDATE SET contact_id = excluded.contact_id, updated_at = now()",
    )
    .bind(firm_id)
    .bind(account_id)
    .bind(person_id)
    .bind(contact_id)
    .execute(pg.pool())
    .await
    .map_err(db_err)?;
    Ok(())
}

fn normalized_emails(emails: &[String]) -> Vec<String> {
    emails
        .iter()
        .map(|email| email.trim().to_lowercase())
        .filter(|email| !email.is_empty())
        .collect()
}

fn matches_desired(remote: &DocuSignContact, desired: &DesiredDocuSignContact) -> bool {
    if remote.name != desired.name {
        return false;
    }
    let remote_emails = normalized_emails(&remote.emails);
    if remote_emails.first() != Some(&desired.preferred_email) {
        return false;
    }
    let remote_set: BTreeSet<&str> = remote_emails.iter().map(String::as_str).collect();
    let desired_set: BTreeSet<&str> = desired.emails.iter().map(String::as_str).collect();
    remote_set == desired_set
}

fn matching_unlinked_contacts(
    remote_list: &[DocuSignContact],
    linked_contact_ids: &BTreeSet<&str>,
    desired_emails: &[String],
) -> Vec<String> {
    let wanted: BTreeSet<&str> = desired_emails.iter().map(String::as_str).collect();
    let mut matched = Vec::new();
    for remote in remote_list {
        if linked_contact_ids.contains(remote.contact_id.as_str()) {
            continue;
        }
        let remote_emails = normalized_emails(&remote.emails);
        if remote_emails
            .iter()
            .any(|email| wanted.contains(email.as_str()))
        {
            matched.push(remote.contact_id.clone());
        }
    }
    matched.sort();
    matched
}
