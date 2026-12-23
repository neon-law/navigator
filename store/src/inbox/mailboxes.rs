//! Receiving scope and explicit access to personal and shared Inbox mail.

use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use super::{inbox_authority, InboxError};
use crate::application_store::ApplicationStore;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mailbox {
    pub id: Uuid,
    pub firm_id: Uuid,
    pub address: String,
    pub owner_person_id: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailboxGrant {
    pub person_id: Uuid,
    pub person_name: String,
    pub conversation_id: Option<Uuid>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Mailbox {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            firm_id: row.try_get("firm_id")?,
            address: row.try_get("address")?,
            owner_person_id: row.try_get("owner_person_id")?,
        })
    }
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for MailboxGrant {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            person_id: row.try_get("person_id")?,
            person_name: row.try_get("person_name")?,
            conversation_id: row.try_get("conversation_id")?,
        })
    }
}

fn normalize_address(address: &str) -> Result<String, InboxError> {
    let address = address.trim().to_ascii_lowercase();
    let valid = address.len() <= 320
        && !address.contains(char::is_whitespace)
        && address.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && !domain.is_empty() && !domain.contains('@')
        });
    if valid {
        Ok(address)
    } else {
        Err(InboxError::Denied)
    }
}

/// Resolve a verified address to the actor's personal mailbox in an admitted Firm.
pub async fn ensure_personal_mailbox(
    db: &ApplicationStore,
    actor: Uuid,
    firm: Uuid,
    address: &str,
) -> Result<Mailbox, InboxError> {
    let address = normalize_address(address)?;
    let person = crate::persons::find_by_any_email(db, &address)
        .await?
        .filter(|person| {
            person.id == actor && person.email_confirmed && person.role.is_lawyer_tier()
        })
        .ok_or(InboxError::Denied)?;
    let pg = inbox_authority().await?;
    sqlx::query_as(
        "INSERT INTO inbox_mailbox (firm_id, address, owner_person_id)
         SELECT $1, $2, $3 FROM person_firm_role f JOIN person p ON p.id = f.person_id
         WHERE f.firm_id = $1 AND p.id = $3 AND p.is_admitted
         ON CONFLICT (firm_id, address, owner_person_id) DO UPDATE SET address = EXCLUDED.address
         RETURNING id, firm_id, address, owner_person_id",
    )
    .bind(firm)
    .bind(address)
    .bind(person.id)
    .fetch_optional(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))?
    .ok_or(InboxError::Denied)
}

/// A shared Inbox may be configured by its Firm's Admin DRI or a system Owner.
pub async fn create_shared_mailbox(
    actor: Uuid,
    firm: Uuid,
    address: &str,
    receiving_route: &str,
) -> Result<Mailbox, InboxError> {
    let address = normalize_address(address)?;
    let route = normalize_address(receiving_route)?;
    let pg = inbox_authority().await?;
    sqlx::query_as(
        "INSERT INTO inbox_mailbox (firm_id, address, receiving_route)
         SELECT $1, $2, $3 FROM person p WHERE p.id = $4 AND p.is_admitted
           AND (p.role = 'owner' OR (p.role = 'admin' AND EXISTS (
               SELECT 1 FROM person_firm_role f
               WHERE f.person_id = p.id AND f.firm_id = $1 AND f.is_dri)))
         RETURNING id, firm_id, address, owner_person_id",
    )
    .bind(firm)
    .bind(address)
    .bind(route)
    .bind(actor)
    .fetch_optional(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))?
    .ok_or(InboxError::Denied)
}

/// Resolve the authenticated transport envelope. Multiple configured routes
/// on the same delivery require an unambiguous retry instead of Firm intake.
pub async fn shared_mailbox_for_envelope(routes: &[String]) -> Result<Option<Mailbox>, InboxError> {
    let pg = inbox_authority().await?;
    let routes: Vec<_> = routes
        .iter()
        .map(|route| route.trim().to_ascii_lowercase())
        .collect();
    let matches: Vec<Mailbox> = sqlx::query_as(
        "SELECT id, firm_id, address, owner_person_id FROM inbox_mailbox
         WHERE receiving_route = ANY($1) LIMIT 2",
    )
    .bind(routes)
    .fetch_all(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))?;
    match matches.as_slice() {
        [] => Ok(None),
        [mailbox] => Ok(Some(mailbox.clone())),
        _ => Err(InboxError::Denied),
    }
}

/// The admitted lawyer-tier or clerk Person in the mailbox's Firm who owns
/// `address`, primary or alias. Their mail through a shared mailbox is the
/// Firm's own outgoing correspondence.
pub async fn firm_author(
    db: &ApplicationStore,
    mailbox: &Mailbox,
    address: &str,
) -> Result<Option<Uuid>, InboxError> {
    let Some(person) = crate::persons::find_by_any_email(db, address)
        .await?
        .filter(|person| person.role.is_lawyer_tier() || person.role.is_clerk())
    else {
        return Ok(None);
    };
    let pg = inbox_authority().await?;
    sqlx::query_scalar(
        "SELECT p.id FROM person p JOIN person_firm_role f ON f.person_id = p.id
         WHERE p.id = $1 AND f.firm_id = $2 AND p.is_admitted",
    )
    .bind(person.id)
    .bind(mailbox.firm_id)
    .fetch_optional(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))
}

/// The list of personal, delegated and shared mailboxes this viewer can reach.
pub async fn visible_mailboxes(actor: Uuid) -> Result<Vec<Mailbox>, InboxError> {
    let pg = inbox_authority().await?;
    sqlx::query_as(
        "SELECT b.id, b.firm_id, b.address, b.owner_person_id FROM inbox_mailbox b
         JOIN person_firm_role f ON f.firm_id = b.firm_id AND f.person_id = $1
         JOIN person p ON p.id = f.person_id
         WHERE p.is_admitted AND p.role IN ('owner', 'admin', 'lawyer', 'clerk')
           AND (b.owner_person_id = $1
             OR (b.owner_person_id IS NULL AND (p.role = 'owner' OR (p.role = 'admin' AND f.is_dri)))
             OR EXISTS (
               SELECT 1 FROM inbox_mailbox_grant g
               WHERE g.mailbox_id = b.id AND g.person_id = $1 AND g.revoked_at IS NULL))
         ORDER BY b.address, b.id",
    )
    .bind(actor)
    .fetch_all(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))
}

const CAN_MANAGE: &str = "SELECT b.id FROM inbox_mailbox b JOIN person p ON p.id = $2
    WHERE b.id = $1 AND p.is_admitted AND (
        (b.owner_person_id = p.id AND p.role IN ('owner', 'admin', 'lawyer')
         AND EXISTS (SELECT 1 FROM person_firm_role f WHERE f.firm_id = b.firm_id AND f.person_id = p.id))
        OR (b.owner_person_id IS NULL AND (p.role = 'owner' OR
            (p.role = 'admin' AND EXISTS (SELECT 1 FROM person_firm_role f
             WHERE f.firm_id = b.firm_id AND f.person_id = p.id AND f.is_dri)))))";

pub async fn mailbox_grants(actor: Uuid, mailbox: Uuid) -> Result<Vec<MailboxGrant>, InboxError> {
    let pg = inbox_authority().await?;
    let may_manage: Option<Uuid> = sqlx::query_scalar(CAN_MANAGE)
        .bind(mailbox)
        .bind(actor)
        .fetch_optional(pg.pool())
        .await
        .map_err(|error| InboxError::Db(error.to_string()))?;
    if may_manage.is_none() {
        return Err(InboxError::NotFound);
    }
    sqlx::query_as(
        "SELECT g.person_id, p.name AS person_name, g.conversation_id FROM inbox_mailbox_grant g
         JOIN person p ON p.id = g.person_id
         WHERE g.mailbox_id = $1 AND g.revoked_at IS NULL ORDER BY p.name, g.person_id",
    )
    .bind(mailbox)
    .fetch_all(pg.pool())
    .await
    .map_err(|error| InboxError::Db(error.to_string()))
}

/// Grant or revoke a single-conversation share, whole-mailbox delegation,
/// or shared Inbox roster membership.
pub async fn set_mailbox_grant(
    actor: Uuid,
    mailbox: Uuid,
    person: Uuid,
    conversation: Option<Uuid>,
    enabled: bool,
) -> Result<(), InboxError> {
    let pg = inbox_authority().await?;
    let mut tx = pg
        .pool()
        .begin()
        .await
        .map_err(|error| InboxError::Db(error.to_string()))?;
    let manage = format!("{CAN_MANAGE} FOR UPDATE OF b");
    let may_manage: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(manage))
        .bind(mailbox)
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| InboxError::Db(error.to_string()))?;
    if may_manage.is_none() {
        return Err(InboxError::NotFound);
    }
    if enabled {
        let eligible: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM inbox_mailbox b JOIN person_firm_role f
                 ON f.firm_id = b.firm_id AND f.person_id = $2
             JOIN person p ON p.id = f.person_id WHERE b.id = $1 AND b.owner_person_id IS DISTINCT FROM p.id
               AND p.is_admitted AND p.role IN ('owner', 'admin', 'lawyer', 'clerk')
               AND ($3::uuid IS NULL OR (b.owner_person_id IS NOT NULL AND EXISTS (
                   SELECT 1 FROM inbox_conversation c WHERE c.id = $3 AND c.mailbox_id = b.id))))",
        )
        .bind(mailbox)
        .bind(person)
        .bind(conversation)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| InboxError::Db(error.to_string()))?;
        if !eligible {
            return Err(InboxError::NotFound);
        }
        sqlx::query(
            "INSERT INTO inbox_mailbox_grant (mailbox_id, person_id, conversation_id, granted_by)
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(mailbox)
        .bind(person)
        .bind(conversation)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .map_err(|error| InboxError::Db(error.to_string()))?;
    } else {
        sqlx::query(
            "UPDATE inbox_mailbox_grant SET revoked_at = now(), revoked_by = $4
             WHERE mailbox_id = $1 AND person_id = $2 AND conversation_id IS NOT DISTINCT FROM $3
               AND revoked_at IS NULL",
        )
        .bind(mailbox)
        .bind(person)
        .bind(conversation)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .map_err(|error| InboxError::Db(error.to_string()))?;
    }
    tx.commit()
        .await
        .map_err(|error| InboxError::Db(error.to_string()))
}
