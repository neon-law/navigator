//! Who is on a firm, who put them there, when, and whether they still sign in (Waleed, 2026-12-05: firm membership is
//! deliberate and visible). Each door that adds someone to a firm on a person's behalf records that person as
//! `person_firm_role.added_by`; a successful browser sign-in stamps `person_sign_in`. Memberships made before this was
//! kept, and those a system sweep grants, name no one.
//!
//! Intake is granted, not implied by membership (security review S9 and S11; Waleed, 2026-12-06): a firm's admins and
//! principals reach its intake inbox, and any other member only once a firm admin grants `intake_access`.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use crate::postgres::tenancy::{db, TenancyError};

/// One member's record on a firm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MembershipRecord {
    /// `admin`, `lawyer` or `clerk`.
    pub membership: String,
    pub principal: bool,
    /// An explicit intake grant; admins and principals reach intake without one.
    pub intake_access: bool,
    pub added_at: DateTime<Utc>,
    /// The person who added them, when a door recorded one.
    pub added_by: Option<String>,
    pub last_signed_in_at: Option<DateTime<Utc>>,
}

/// Record `actor` as the person who added `person_id` to `firm_id`, unless the membership already names someone.
///
/// # Errors
/// The write fails.
pub async fn record_added_by(
    person_id: Uuid,
    firm_id: Uuid,
    actor: Uuid,
) -> Result<(), TenancyError> {
    let pg = db().await?;
    sqlx::query(
        "UPDATE person_firm_role SET added_by=$3 \
         WHERE person_id=$1 AND firm_id=$2 AND added_by IS NULL AND person_id<>$3",
    )
    .bind(person_id)
    .bind(firm_id)
    .bind(actor)
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// Record `actor` as the person who added a newly created person to each firm the creation granted.
///
/// # Errors
/// The write fails.
pub async fn record_new_person_added_by(person_id: Uuid, actor: Uuid) -> Result<(), TenancyError> {
    let pg = db().await?;
    sqlx::query(
        "UPDATE person_firm_role SET added_by=$2 WHERE person_id=$1 AND added_by IS NULL AND person_id<>$2",
    )
    .bind(person_id)
    .bind(actor)
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// Stamp `person_id`'s last sign-in as now.
///
/// # Errors
/// The write fails.
pub async fn record_sign_in(person_id: Uuid) -> Result<(), TenancyError> {
    let pg = db().await?;
    sqlx::query(
        "INSERT INTO person_sign_in (person_id, last_signed_in_at) VALUES ($1, clock_timestamp()) \
         ON CONFLICT (person_id) DO UPDATE SET last_signed_in_at = EXCLUDED.last_signed_in_at",
    )
    .bind(person_id)
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// Every member's record on `firm_id`, by person.
///
/// # Errors
/// The read fails.
pub async fn for_firm(firm_id: Uuid) -> Result<HashMap<Uuid, MembershipRecord>, TenancyError> {
    let pg = db().await?;
    Ok(sqlx::query(
        "SELECT m.person_id, m.membership, m.is_principal, m.intake_access, m.inserted_at, \
                a.name AS added_by, s.last_signed_in_at \
         FROM person_firm_role m \
         LEFT JOIN person a ON a.id = m.added_by \
         LEFT JOIN person_sign_in s ON s.person_id = m.person_id \
         WHERE m.firm_id = $1",
    )
    .bind(firm_id)
    .fetch_all(pg.pool())
    .await?
    .iter()
    .map(|row| {
        (
            row.get("person_id"),
            MembershipRecord {
                membership: row.get("membership"),
                principal: row.get("is_principal"),
                intake_access: row.get("intake_access"),
                added_at: row.get("inserted_at"),
                added_by: row.get("added_by"),
                last_signed_in_at: row.get("last_signed_in_at"),
            },
        )
    })
    .collect())
}

impl MembershipRecord {
    /// Whether this member reaches the firm's intake inbox.
    #[must_use]
    pub fn reaches_intake(&self) -> bool {
        self.membership == "admin" || self.principal || self.intake_access
    }
}

/// The SQL test for a `person_firm_role` row, named `alias` in its query, that reaches its firm's intake: the one
/// statement of the rule in SQL, so every intake door applies the same test as [`MembershipRecord::reaches_intake`].
pub(crate) fn reaches_intake_sql(alias: &str) -> String {
    format!("({alias}.membership = 'admin' OR {alias}.is_principal OR {alias}.intake_access)")
}

/// The firms whose intake inbox `person_id` reaches.
///
/// # Errors
/// The read fails.
pub async fn intake_firm_ids(person_id: Uuid) -> Result<Vec<Uuid>, TenancyError> {
    let pg = db().await?;
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT m.firm_id FROM person_firm_role m WHERE m.person_id = $1 AND {} ORDER BY m.firm_id",
        reaches_intake_sql("m")
    )))
    .bind(person_id)
    .fetch_all(pg.pool())
    .await?)
}

/// Whether `person_id` reaches `firm_id`'s intake inbox.
///
/// # Errors
/// The read fails.
pub async fn reaches_intake(person_id: Uuid, firm_id: Uuid) -> Result<bool, TenancyError> {
    Ok(intake_firm_ids(person_id).await?.contains(&firm_id))
}

/// Grant or remove a member's intake access. Only an admin of the firm (or the Owner) may; the person must be a member.
/// An admin or principal reaches intake regardless, so the grant matters only for lawyers and clerks.
///
/// # Errors
/// [`crate::firms::FirmError::NotAuthorized`], [`crate::firms::FirmError::NotAMember`], or a database failure.
pub async fn set_intake_access(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    firm_id: Uuid,
    person_id: Uuid,
    grant: bool,
) -> Result<(), crate::firms::FirmError> {
    let pg = db().await?;
    crate::postgres::tenancy::authorize_firm_management(
        pg.pool(),
        actor_role,
        actor_person_id,
        firm_id,
    )
    .await?;
    let updated = sqlx::query(
        "UPDATE person_firm_role SET intake_access=$3, updated_at=now() WHERE person_id=$1 AND firm_id=$2",
    )
    .bind(person_id)
    .bind(firm_id)
    .bind(grant)
    .execute(pg.pool())
    .await
    .map_err(TenancyError::Query)?;
    if updated.rows_affected() == 0 {
        return Err(crate::firms::FirmError::NotAMember(person_id, firm_id));
    }
    Ok(())
}

/// Grant or remove intake directly, for fixtures whose firm members work the intake inbox.
#[cfg(test)]
pub(crate) async fn grant_intake_for_test(person_id: Uuid, firm_id: Uuid, grant: bool) {
    let pg = db().await.unwrap();
    sqlx::query("UPDATE person_firm_role SET intake_access=$3 WHERE person_id=$1 AND firm_id=$2")
        .bind(person_id)
        .bind(firm_id)
        .bind(grant)
        .execute(pg.pool())
        .await
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_membership_records_who_added_it_and_the_last_sign_in() {
        crate::test_support::with_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let [admin, member, firm] = std::array::from_fn(|_| Uuid::now_v7());
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "INSERT INTO person (id,name,email) VALUES ('{admin}','Admin','{admin}@example.com'), \
                   ('{member}','Member','{member}@example.com'); \
                 INSERT INTO firm (id,name,slug,status) VALUES ('{firm}','{firm}','{firm}','active'); \
                 INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES \
                   ('{admin}','{firm}','admin'), ('{member}','{firm}','lawyer');"
            )))
            .execute(pg.pool())
            .await
            .unwrap();
            record_added_by(member, firm, admin).await.unwrap();
            record_added_by(admin, firm, admin).await.unwrap();
            record_sign_in(member).await.unwrap();
            record_sign_in(member).await.unwrap();
            let records = for_firm(firm).await.unwrap();
            assert_eq!(records[&member].added_by.as_deref(), Some("Admin"));
            assert!(records[&member].last_signed_in_at.is_some());
            assert_eq!(records[&admin].added_by, None, "no one adds themself");
            assert_eq!(records[&admin].last_signed_in_at, None);
            // A later door does not overwrite the person who added them.
            record_added_by(member, firm, member).await.unwrap();
            assert_eq!(
                for_firm(firm).await.unwrap()[&member].added_by.as_deref(),
                Some("Admin")
            );
        })
        .await;
    }

    #[tokio::test]
    async fn adding_an_existing_person_to_a_firm_records_who_added_them() {
        crate::test_support::with_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let [admin, member, firm] = std::array::from_fn(|_| Uuid::now_v7());
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "INSERT INTO person (id,name,email,role) VALUES ('{admin}','Admin','{admin}@example.com','admin'), \
                   ('{member}','Member','{member}@example.com','lawyer'); \
                 INSERT INTO firm (id,name,slug,status) VALUES ('{firm}','{firm}','{firm}','active'); \
                 INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ('{admin}','{firm}','admin');"
            )))
            .execute(pg.pool())
            .await
            .unwrap();
            crate::firms::grant_membership(
                &crate::test_support::uninitialized_store(),
                crate::persons::Role::Owner,
                Some(admin),
                member,
                firm,
            )
            .await
            .unwrap();
            assert_eq!(
                for_firm(firm).await.unwrap()[&member].added_by.as_deref(),
                Some("Admin")
            );
        })
        .await;
    }
}

#[cfg(test)]
mod intake_tests {
    use super::*;
    use crate::persons::Role;

    #[tokio::test]
    async fn intake_reaches_admins_and_principals_and_grants_only() {
        crate::test_support::with_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let [admin, principal, lawyer, clerk, outsider, firm] = std::array::from_fn(|_| Uuid::now_v7());
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "INSERT INTO person (id,name,email,role) VALUES ('{admin}','A','{admin}@example.com','admin'), \
                   ('{principal}','P','{principal}@example.com','lawyer'), ('{lawyer}','L','{lawyer}@example.com','lawyer'), \
                   ('{clerk}','C','{clerk}@example.com','clerk'), ('{outsider}','O','{outsider}@example.com','admin'); \
                 INSERT INTO firm (id,name,slug,status) VALUES ('{firm}','{firm}','{firm}','active'); \
                 INSERT INTO person_firm_role (person_id,firm_id,membership,is_principal) VALUES \
                   ('{admin}','{firm}','admin',false), ('{principal}','{firm}','lawyer',true), \
                   ('{lawyer}','{firm}','lawyer',false), ('{clerk}','{firm}','clerk',false);"
            )))
            .execute(pg.pool())
            .await
            .unwrap();
            for person in [admin, principal] {
                assert!(reaches_intake(person, firm).await.unwrap());
            }
            for person in [lawyer, clerk, outsider] {
                assert!(!reaches_intake(person, firm).await.unwrap(), "membership alone grants no intake");
            }
            // A lawyer, even a principal, and an admin of another firm cannot grant it.
            for actor in [(Role::Lawyer, principal), (Role::Admin, outsider)] {
                assert!(matches!(
                    set_intake_access(actor.0, Some(actor.1), firm, clerk, true).await,
                    Err(crate::firms::FirmError::NotAuthorized)
                ));
            }
            set_intake_access(Role::Admin, Some(admin), firm, clerk, true).await.unwrap();
            assert!(reaches_intake(clerk, firm).await.unwrap());
            assert!(for_firm(firm).await.unwrap()[&clerk].reaches_intake());
            set_intake_access(Role::Admin, Some(admin), firm, clerk, false).await.unwrap();
            assert!(!reaches_intake(clerk, firm).await.unwrap());
            assert!(matches!(
                set_intake_access(Role::Admin, Some(admin), firm, outsider, true).await,
                Err(crate::firms::FirmError::NotAMember(..))
            ));
        })
        .await;
    }
}
