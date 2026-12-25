//! PostgreSQL authority for Firms, Brands, Firm Brands, Firm memberships,
//! Projects and Project participation.
//!
//! These canonical rows require PostgreSQL configuration and completed historical
//! enrollment. Application operations return admission and database failures;
//! they do not copy writes into the legacy import source.

use crate::{brands, firms};
use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

#[cfg(test)]
tokio::task_local! {
    static TEST_TENANCY_DB: crate::postgres::PostgresDb;
    static TEST_TENANCY_AUTHORITY: bool;
}

#[derive(Debug, thiserror::Error)]
pub enum TenancyError {
    #[error("PostgreSQL tenancy authority configuration is invalid")]
    Configuration,
    #[error("PostgreSQL is unavailable for tenancy authority")]
    Postgres(#[from] crate::postgres::PostgresError),
    #[error("PostgreSQL tenancy operation failed")]
    Query(#[from] sqlx::Error),
    #[error("PostgreSQL returned an invalid tenancy row")]
    InvalidRow,
}

/// Source selection is confined to the explicit importer context.
pub(crate) async fn db() -> Result<crate::postgres::PostgresDb, TenancyError> {
    #[cfg(test)]
    if let Ok(pg) = TEST_TENANCY_DB.try_with(Clone::clone) {
        return Ok(pg);
    }
    Ok(crate::postgres::PostgresDb::application().await?)
}

#[cfg(test)]
pub(crate) async fn with_test_db<T>(
    pg: crate::postgres::PostgresDb,
    future: impl std::future::Future<Output = T>,
) -> T {
    TEST_TENANCY_DB.scope(pg, future).await
}

/// Run `future` as a deployment with the tenancy switch set to `enabled`,
/// resolving PostgreSQL to `pg`.
#[cfg(test)]
pub(crate) async fn with_test_authority<T>(
    pg: crate::postgres::PostgresDb,
    enabled: bool,
    future: impl std::future::Future<Output = T>,
) -> T {
    TEST_TENANCY_AUTHORITY
        .scope(enabled, TEST_TENANCY_DB.scope(pg, future))
        .await
}

fn time(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn firm(row: &sqlx::postgres::PgRow) -> Result<firms::Firm, TenancyError> {
    Ok(firms::Firm {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        slug: row.try_get("slug")?,
        status: row.try_get("status")?,
        entity_id: row.try_get("entity_id")?,
        portal_theme_brand_key: row.try_get("portal_theme_brand_key")?,
        approved_email_domain: row.try_get("approved_email_domain")?,
        plan_contact_email: row.try_get("plan_contact_email")?,
        inserted_at: time(row.try_get("inserted_at")?),
        updated_at: time(row.try_get("updated_at")?),
    })
}

fn brand(row: &sqlx::postgres::PgRow) -> Result<brands::Brand, TenancyError> {
    Ok(brands::Brand {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        key: row.try_get("brand_key")?,
        firm_id: row.try_get("firm_id")?,
        primary_color: row.try_get("primary_color")?,
        accent_color: row.try_get("accent_color")?,
        typeface: row.try_get("typeface")?,
        is_law_firm: row.try_get("is_law_firm")?,
        legal_entity: row.try_get("legal_entity")?,
        logo_object_key: row.try_get("logo_object_key")?,
        logo_content_type: row.try_get("logo_content_type")?,
        font_family: row.try_get("font_family")?,
        font_object_key: row.try_get("font_object_key")?,
        font_licence: row.try_get("font_licence")?,
        website_url: row.try_get("website_url")?,
        inserted_at: time(row.try_get("inserted_at")?),
        updated_at: time(row.try_get("updated_at")?),
    })
}

/// Read a Firm by id from the authoritative store.
pub async fn find_firm(id: Uuid) -> Result<Option<firms::Firm>, TenancyError> {
    let pg = db().await?;
    find_firm_on(&pg, id).await
}

pub(crate) async fn find_firm_on(
    pg: &crate::postgres::PostgresDb,
    id: Uuid,
) -> Result<Option<firms::Firm>, TenancyError> {
    let row = sqlx::query(
        "SELECT id,name,slug,status,entity_id,portal_theme_brand_key,approved_email_domain,plan_contact_email,inserted_at,updated_at FROM firm WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(pg.pool())
    .await?;
    row.as_ref().map(firm).transpose()
}

pub async fn create_firm(input: &firms::NewFirm) -> Result<firms::Firm, firms::FirmError> {
    let pg = db().await?;
    create_firm_on(&pg, input).await
}

pub(crate) async fn create_firm_on(
    pg: &crate::postgres::PostgresDb,
    input: &firms::NewFirm,
) -> Result<firms::Firm, firms::FirmError> {
    let entity_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM entity WHERE id=$1)")
        .bind(input.entity_id)
        .fetch_one(pg.pool())
        .await?;
    if !entity_exists {
        return Err(firms::FirmError::NoSuchEntity(input.entity_id));
    }
    let role: Option<String> = sqlx::query_scalar("SELECT role FROM person WHERE id=$1")
        .bind(input.admin_dri_person_id)
        .fetch_optional(pg.pool())
        .await?;
    let Some(role) = role else {
        return Err(firms::FirmError::NoSuchPerson(input.admin_dri_person_id));
    };
    if !matches!(role.as_str(), "admin" | "owner") {
        return Err(firms::FirmError::IneligibleAdminDriTier(
            input.admin_dri_person_id,
        ));
    }
    let slug = firms::slug::derive(&input.name);
    if !firms::slug::is_valid(&slug) {
        return Err(firms::FirmError::InvalidSlug(slug));
    }
    let id = Uuid::new_v4();
    let membership_id = Uuid::new_v4();
    let mut tx = pg.pool().begin().await?;
    let row = sqlx::query("INSERT INTO firm (id,name,slug,status,entity_id) VALUES ($1,$2,$3,$4,$5) RETURNING id,name,slug,status,entity_id,portal_theme_brand_key,approved_email_domain,plan_contact_email,inserted_at,updated_at")
        .bind(id).bind(&input.name).bind(&slug).bind(&input.status).bind(input.entity_id)
        .fetch_one(&mut *tx).await.map_err(|error| {
            match error.as_database_error().and_then(sqlx::error::DatabaseError::constraint) {
                Some("firm_slug") => firms::FirmError::DuplicateSlug(slug.clone()),
                Some("firm_entity") => firms::FirmError::DuplicateEntity,
                _ => firms::FirmError::Postgres(TenancyError::Query(error)),
            }
        })?;
    // A new firm's Admin DRI is its first principal, who names any others.
    sqlx::query("INSERT INTO person_firm_role (id,person_id,firm_id,membership,is_dri,is_principal) VALUES ($1,$2,$3,'admin',true,true)")
        .bind(membership_id).bind(input.admin_dri_person_id).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    firm(&row).map_err(firms::FirmError::Postgres)
}

pub async fn update_firm(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    firm_id: Uuid,
    input: &firms::FirmEdit,
) -> Result<firms::Firm, firms::FirmError> {
    let pg = db().await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM firm WHERE id=$1)")
        .bind(firm_id)
        .fetch_one(pg.pool())
        .await?;
    if !exists {
        return Err(firms::FirmError::NoSuchFirm(firm_id));
    }
    authorize_firm_management(pg.pool(), actor_role, actor_person_id, firm_id).await?;
    if input.approved_email_domain.is_some() && actor_role != crate::persons::Role::Owner {
        return Err(firms::FirmError::NotAuthorized);
    }
    if let Some(entity_id) = input.entity_id {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM entity WHERE id=$1)")
            .bind(entity_id)
            .fetch_one(pg.pool())
            .await?;
        if !exists {
            return Err(firms::FirmError::NoSuchEntity(entity_id));
        }
    }
    if let Some(Some(key)) = &input.portal_theme_brand_key {
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM brand WHERE brand_key=$1 AND firm_id=$2)",
        )
        .bind(key)
        .bind(firm_id)
        .fetch_one(pg.pool())
        .await?;
        if !owned {
            return Err(firms::FirmError::ThemeBrandNotOwned(firm_id, key.clone()));
        }
    }
    let row = sqlx::query("UPDATE firm SET name=CASE WHEN $2 THEN $3 ELSE name END, status=CASE WHEN $4 THEN $5 ELSE status END, entity_id=CASE WHEN $6 THEN $7 ELSE entity_id END, portal_theme_brand_key=CASE WHEN $8 THEN $9 ELSE portal_theme_brand_key END, approved_email_domain=COALESCE($10,approved_email_domain), plan_contact_email=CASE WHEN $11 THEN $12 ELSE plan_contact_email END, updated_at=now() WHERE id=$1 RETURNING id,name,slug,status,entity_id,portal_theme_brand_key,approved_email_domain,plan_contact_email,inserted_at,updated_at")
        .bind(firm_id)
        .bind(input.name.is_some()).bind(input.name.as_deref())
        .bind(input.status.is_some()).bind(input.status.as_deref())
        .bind(input.entity_id.is_some()).bind(input.entity_id)
        .bind(input.portal_theme_brand_key.is_some()).bind(input.portal_theme_brand_key.clone().flatten())
        .bind(input.approved_email_domain.as_deref().map(str::trim).map(str::to_ascii_lowercase))
        .bind(input.plan_contact_email.is_some())
        .bind(input.plan_contact_email.clone().flatten().map(|email| email.trim().to_ascii_lowercase()))
        .fetch_one(pg.pool()).await.map_err(|error| {
            match error.as_database_error().and_then(sqlx::error::DatabaseError::constraint) {
                Some("firm_entity") => firms::FirmError::DuplicateEntity,
                Some("firm_approved_email_domain_format") => firms::FirmError::InvalidApprovedEmailDomain,
                Some("firm_plan_contact_email_format") => firms::FirmError::InvalidPlanContactEmail,
                _ => firms::FirmError::Postgres(TenancyError::Query(error)),
            }
        })?;
    firm(&row).map_err(firms::FirmError::Postgres)
}

pub async fn delete_firm(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    firm_id: Uuid,
) -> Result<(), firms::FirmError> {
    let pg = db().await?;
    let mut tx = pg.pool().begin().await?;
    let firm_row = sqlx::query("SELECT id FROM firm WHERE id=$1 FOR UPDATE")
        .bind(firm_id)
        .fetch_optional(&mut *tx)
        .await?;
    if firm_row.is_none() {
        return Err(firms::FirmError::NoSuchFirm(firm_id));
    }
    authorize_firm_management(pg.pool(), actor_role, actor_person_id, firm_id).await?;
    let owns_projects: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM project WHERE firm_id=$1)")
            .bind(firm_id)
            .fetch_one(&mut *tx)
            .await?;
    if owns_projects {
        return Err(firms::FirmError::FirmOwnsProjects(firm_id));
    }
    let owns_brands: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM brand WHERE firm_id=$1)")
            .bind(firm_id)
            .fetch_one(&mut *tx)
            .await?;
    if owns_brands {
        return Err(firms::FirmError::FirmOwnsBrands(firm_id));
    }
    sqlx::query("DELETE FROM person_firm_role WHERE firm_id=$1")
        .bind(firm_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM firm_brand WHERE firm_id=$1")
        .bind(firm_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM firm WHERE id=$1")
        .bind(firm_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn authorize_firm_management(
    pool: &sqlx::PgPool,
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    firm_id: Uuid,
) -> Result<(), firms::FirmError> {
    authorize_firm_management_on(pool, actor_role, actor_person_id, firm_id).await
}

pub(crate) async fn authorize_firm_management_on<'e, E>(
    executor: E,
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    firm_id: Uuid,
) -> Result<(), firms::FirmError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    if actor_role == crate::persons::Role::Owner {
        return Ok(());
    }
    if actor_role != crate::persons::Role::Admin {
        return Err(firms::FirmError::NotAuthorized);
    }
    let Some(person_id) = actor_person_id else {
        return Err(firms::FirmError::NotAuthorized);
    };
    let membership: Option<String> = sqlx::query_scalar(
        "SELECT membership FROM person_firm_role WHERE person_id=$1 AND firm_id=$2",
    )
    .bind(person_id)
    .bind(firm_id)
    .fetch_optional(executor)
    .await?;
    match membership.as_deref() {
        Some("admin") => Ok(()),
        _ => Err(firms::FirmError::NotAuthorized),
    }
}

/// Read all Firms in stable id order.
pub async fn all_firms() -> Result<Vec<firms::Firm>, TenancyError> {
    let pg = db().await?;
    sqlx::query(
        "SELECT id,name,slug,status,entity_id,portal_theme_brand_key,approved_email_domain,plan_contact_email,inserted_at,updated_at FROM firm ORDER BY name,id",
    )
    .fetch_all(pg.pool())
    .await?
    .iter()
    .map(firm)
    .collect()
}

pub async fn firm_by_entity(entity_id: Uuid) -> Result<Option<firms::Firm>, TenancyError> {
    let pg = db().await?;
    let row = sqlx::query("SELECT id,name,slug,status,entity_id,portal_theme_brand_key,approved_email_domain,plan_contact_email,inserted_at,updated_at FROM firm WHERE entity_id=$1 LIMIT 1")
        .bind(entity_id).fetch_optional(pg.pool()).await?;
    row.as_ref().map(firm).transpose()
}

pub async fn memberships_for_person(
    person_id: Uuid,
) -> Result<Vec<firms::PersonFirmRole>, TenancyError> {
    membership_query("SELECT id,person_id,firm_id,membership,is_dri,inserted_at,updated_at FROM person_firm_role WHERE person_id=$1 ORDER BY inserted_at,id", person_id).await
}

pub async fn memberships_for_firm(
    firm_id: Uuid,
) -> Result<Vec<firms::PersonFirmRole>, TenancyError> {
    membership_query("SELECT id,person_id,firm_id,membership,is_dri,inserted_at,updated_at FROM person_firm_role WHERE firm_id=$1 ORDER BY inserted_at,id", firm_id).await
}

pub async fn all_memberships() -> Result<Vec<firms::PersonFirmRole>, TenancyError> {
    let pg = db().await?;
    sqlx::query("SELECT id,person_id,firm_id,membership,is_dri,inserted_at,updated_at FROM person_firm_role ORDER BY firm_id,person_id")
        .fetch_all(pg.pool()).await?.iter().map(membership_row).collect()
}

pub async fn membership(
    person_id: Uuid,
    firm_id: Uuid,
) -> Result<Option<firms::PersonFirmRole>, TenancyError> {
    let pg = db().await?;
    let row = sqlx::query("SELECT id,person_id,firm_id,membership,is_dri,inserted_at,updated_at FROM person_firm_role WHERE person_id=$1 AND firm_id=$2 LIMIT 1")
        .bind(person_id).bind(firm_id).fetch_optional(pg.pool()).await?;
    row.as_ref().map(membership_row).transpose()
}

pub async fn add_membership(
    input: &firms::NewPersonFirmRole,
) -> Result<firms::PersonFirmRole, firms::FirmError> {
    let pg = db().await?;
    add_membership_on(&pg, input).await
}

pub(crate) async fn add_membership_on(
    pg: &crate::postgres::PostgresDb,
    input: &firms::NewPersonFirmRole,
) -> Result<firms::PersonFirmRole, firms::FirmError> {
    let role: Option<String> = sqlx::query_scalar("SELECT role FROM person WHERE id=$1")
        .bind(input.person_id)
        .fetch_optional(pg.pool())
        .await?;
    match role.as_deref() {
        None => return Err(firms::FirmError::NoSuchPerson(input.person_id)),
        Some("client") => return Err(firms::FirmError::ClientCannotJoinFirm(input.person_id)),
        Some(_) => {}
    }
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM firm WHERE id=$1)")
        .bind(input.firm_id)
        .fetch_one(pg.pool())
        .await?;
    if !exists {
        return Err(firms::FirmError::NoSuchFirm(input.firm_id));
    }
    let row = sqlx::query("INSERT INTO person_firm_role (id,person_id,firm_id,membership,is_dri) VALUES ($1,$2,$3,$4,$5) RETURNING id,person_id,firm_id,membership,is_dri,inserted_at,updated_at")
        .bind(Uuid::new_v4())
        .bind(input.person_id)
        .bind(input.firm_id)
        .bind(input.membership.as_str())
        .bind(input.is_dri)
        .fetch_one(pg.pool())
        .await
        .map_err(|error| {
            match error.as_database_error().and_then(sqlx::error::DatabaseError::constraint) {
                Some("person_firm_role_person_id_firm_id_key") => firms::FirmError::DuplicateMembership,
                _ => membership_grant_error(error),
            }
        })?;
    membership_row(&row).map_err(firms::FirmError::Postgres)
}

fn membership_grant_error(error: sqlx::Error) -> firms::FirmError {
    match error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::constraint)
    {
        Some("firm_approved_email_domain") => firms::FirmError::UnapprovedEmailDomain,
        _ => firms::FirmError::Postgres(TenancyError::Query(error)),
    }
}

pub async fn update_membership(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    person_id: Uuid,
    firm_id: Uuid,
    membership: firms::FirmMembership,
) -> Result<firms::PersonFirmRole, firms::FirmError> {
    change_membership(
        actor_role,
        actor_person_id,
        person_id,
        firm_id,
        MembershipChange::Set(membership),
    )
    .await
}

enum MembershipChange {
    Set(firms::FirmMembership),
    Demote,
    DemoteOrConfirm,
}

pub(crate) async fn demote_admin(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    person_id: Uuid,
    firm_id: Uuid,
) -> Result<firms::PersonFirmRole, firms::FirmError> {
    change_membership(
        actor_role,
        actor_person_id,
        person_id,
        firm_id,
        MembershipChange::Demote,
    )
    .await
}

pub(crate) async fn demote_admin_or_confirm(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    person_id: Uuid,
    firm_id: Uuid,
) -> Result<firms::PersonFirmRole, firms::FirmError> {
    change_membership(
        actor_role,
        actor_person_id,
        person_id,
        firm_id,
        MembershipChange::DemoteOrConfirm,
    )
    .await
}

async fn change_membership(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    person_id: Uuid,
    firm_id: Uuid,
    requested: MembershipChange,
) -> Result<firms::PersonFirmRole, firms::FirmError> {
    use firms::FirmMembership::{Admin, Lawyer};

    let pg = db().await?;
    authorize_firm_management(pg.pool(), actor_role, actor_person_id, firm_id).await?;
    let mut tx = pg.pool().begin().await?;
    let locked_firm: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM firm WHERE id=$1 FOR UPDATE")
            .bind(firm_id)
            .fetch_optional(&mut *tx)
            .await?;
    if locked_firm.is_none() {
        return Err(firms::FirmError::NoSuchFirm(firm_id));
    }
    let row = sqlx::query("SELECT id,person_id,firm_id,membership,is_dri,inserted_at,updated_at FROM person_firm_role WHERE person_id=$1 AND firm_id=$2 FOR UPDATE")
        .bind(person_id).bind(firm_id).fetch_optional(&mut *tx).await?
        .ok_or(firms::FirmError::NotAMember(person_id, firm_id))?;
    authorize_firm_management_on(&mut *tx, actor_role, actor_person_id, firm_id).await?;
    let current = membership_row(&row).map_err(firms::FirmError::Postgres)?;
    let membership = match (requested, current.membership) {
        (MembershipChange::Set(membership), _) => membership,
        (MembershipChange::Demote | MembershipChange::DemoteOrConfirm, Admin) => Lawyer,
        (MembershipChange::DemoteOrConfirm, Lawyer) => {
            require_admin_removal(&mut tx, actor_role, actor_person_id, person_id, firm_id).await?;
            return Ok(current);
        }
        _ => return Err(firms::FirmError::NotAuthorized),
    };
    if current.is_dri && membership != Admin {
        return Err(firms::FirmError::WouldLeaveFirmWithoutAdminDri(firm_id));
    }
    if current.membership == firms::FirmMembership::Admin
        && membership != firms::FirmMembership::Admin
    {
        require_admin_removal(&mut tx, actor_role, actor_person_id, person_id, firm_id).await?;
    }
    if !actor_role.is_owner() {
        if membership == Admin && current.membership != Admin {
            return Err(firms::FirmError::NotAuthorized);
        }
        let role: String = sqlx::query_scalar("SELECT role FROM person WHERE id=$1 FOR SHARE")
            .bind(person_id)
            .fetch_one(&mut *tx)
            .await?;
        if role == "owner" {
            return Err(firms::FirmError::NotAuthorized);
        }
    }
    let updated = sqlx::query("UPDATE person_firm_role SET membership=$3,updated_at=now() WHERE person_id=$1 AND firm_id=$2 RETURNING id,person_id,firm_id,membership,is_dri,inserted_at,updated_at")
        .bind(person_id).bind(firm_id).bind(membership.as_str())
        .fetch_one(&mut *tx).await.map_err(membership_grant_error)?;
    tx.commit().await?;
    membership_row(&updated).map_err(firms::FirmError::Postgres)
}

/// Give an existing Person a membership at a Firm. The membership follows the
/// Person's role, so a grant never raises anyone's standing; an Admin
/// membership is the Owner's to grant, as creating an Admin is, and an Admin
/// grants only a Person already in this Firm's directory.
pub async fn grant_membership(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    person_id: Uuid,
    firm_id: Uuid,
) -> Result<firms::PersonFirmRole, firms::FirmError> {
    let pg = db().await?;
    authorize_firm_management(pg.pool(), actor_role, actor_person_id, firm_id).await?;
    let role: Option<String> = sqlx::query_scalar("SELECT role FROM person WHERE id=$1")
        .bind(person_id)
        .fetch_optional(pg.pool())
        .await?;
    let role = role.ok_or(firms::FirmError::NoSuchPerson(person_id))?;
    let membership = match crate::persons::Role::parse(&role) {
        Some(crate::persons::Role::Owner) => firms::FirmMembership::Admin,
        Some(role) => firms::FirmMembership::for_role(role)
            .ok_or(firms::FirmError::ClientCannotJoinFirm(person_id))?,
        None => return Err(firms::FirmError::NoSuchPerson(person_id)),
    };
    if actor_role != crate::persons::Role::Owner {
        // An Admin grants only a Person this Firm can already see, so a grant
        // never reaches into another Firm's directory.
        let visible: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM firm_visible_person WHERE firm_id=$1 AND person_id=$2)",
        )
        .bind(firm_id)
        .bind(person_id)
        .fetch_one(pg.pool())
        .await?;
        if !visible || membership == firms::FirmMembership::Admin {
            return Err(firms::FirmError::NotAuthorized);
        }
    }
    add_membership_on(
        &pg,
        &firms::NewPersonFirmRole {
            person_id,
            firm_id,
            membership,
            is_dri: false,
        },
    )
    .await
}

pub async fn remove_membership(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    person_id: Uuid,
    firm_id: Uuid,
) -> Result<(), firms::FirmError> {
    let pg = db().await?;
    authorize_firm_management(pg.pool(), actor_role, actor_person_id, firm_id).await?;
    let mut tx = pg.pool().begin().await?;
    let locked_firm: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM firm WHERE id=$1 FOR UPDATE")
            .bind(firm_id)
            .fetch_optional(&mut *tx)
            .await?;
    if locked_firm.is_none() {
        return Err(firms::FirmError::NoSuchFirm(firm_id));
    }
    let row = sqlx::query(
        "SELECT membership,is_dri FROM person_firm_role WHERE person_id=$1 AND firm_id=$2 FOR UPDATE",
    )
    .bind(person_id)
    .bind(firm_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(firms::FirmError::NotAMember(person_id, firm_id))?;
    let is_dri: bool = row.try_get("is_dri")?;
    if is_dri {
        return Err(firms::FirmError::WouldLeaveFirmWithoutAdminDri(firm_id));
    }
    if row.try_get::<String, _>("membership")? == "admin" {
        require_admin_removal(&mut tx, actor_role, actor_person_id, person_id, firm_id).await?;
    }
    sqlx::query("DELETE FROM person_firm_role WHERE person_id=$1 AND firm_id=$2")
        .bind(person_id)
        .bind(firm_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

// The caller holds the Firm row lock, which serializes this check with DRI transfers.
async fn require_admin_removal(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    target_person_id: Uuid,
    firm_id: Uuid,
) -> Result<(), firms::FirmError> {
    let Some(actor_person_id) = actor_person_id else {
        return Err(firms::FirmError::NotAuthorized);
    };
    if actor_person_id == target_person_id {
        return Err(firms::FirmError::NotAuthorized);
    }
    if actor_role.is_owner() {
        return Ok(());
    }
    let is_dri: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM person_firm_role
            WHERE person_id=$1 AND firm_id=$2 AND membership='admin' AND is_dri
        )",
    )
    .bind(actor_person_id)
    .bind(firm_id)
    .fetch_one(&mut **tx)
    .await?;
    if is_dri {
        Ok(())
    } else {
        Err(firms::FirmError::NotAuthorized)
    }
}

pub async fn appoint_admin_dri(
    actor_role: crate::persons::Role,
    firm_id: Uuid,
    person_id: Uuid,
) -> Result<firms::PersonFirmRole, firms::FirmError> {
    if actor_role != crate::persons::Role::Owner {
        return Err(firms::FirmError::NotAuthorized);
    }
    let pg = db().await?;
    appoint_admin_dri_on(&pg, firm_id, person_id).await
}

pub(crate) async fn appoint_admin_dri_on(
    pg: &crate::postgres::PostgresDb,
    firm_id: Uuid,
    person_id: Uuid,
) -> Result<firms::PersonFirmRole, firms::FirmError> {
    let mut tx = pg.pool().begin().await?;
    let firm_row = sqlx::query("SELECT id FROM firm WHERE id=$1 FOR UPDATE")
        .bind(firm_id)
        .fetch_optional(&mut *tx)
        .await?;
    if firm_row.is_none() {
        return Err(firms::FirmError::NoSuchFirm(firm_id));
    }
    let person_role: Option<String> = sqlx::query_scalar("SELECT role FROM person WHERE id=$1")
        .bind(person_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(person_role) = person_role else {
        return Err(firms::FirmError::NoSuchPerson(person_id));
    };
    if !matches!(person_role.as_str(), "owner" | "admin") {
        return Err(firms::FirmError::IneligibleAdminDriTier(person_id));
    }
    let membership = sqlx::query(
        "SELECT membership FROM person_firm_role WHERE person_id=$1 AND firm_id=$2 FOR UPDATE",
    )
    .bind(person_id)
    .bind(firm_id)
    .fetch_optional(&mut *tx)
    .await?;
    match membership {
        None if person_role == "owner" => {
            sqlx::query("UPDATE person_firm_role SET is_dri=false,updated_at=now() WHERE firm_id=$1 AND is_dri=true")
                .bind(firm_id).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO person_firm_role (id,person_id,firm_id,membership,is_dri) VALUES ($1,$2,$3,'admin',true)")
                .bind(Uuid::new_v4()).bind(person_id).bind(firm_id).execute(&mut *tx).await?;
        }
        None => return Err(firms::FirmError::AdminDriCrossFirm(person_id, firm_id)),
        Some(row) => {
            let membership: String = row.try_get("membership")?;
            if membership != "admin" {
                return Err(firms::FirmError::WrongAdminDriMembership(
                    person_id, firm_id,
                ));
            }
            sqlx::query("UPDATE person_firm_role SET is_dri=false,updated_at=now() WHERE firm_id=$1 AND is_dri=true")
                .bind(firm_id).execute(&mut *tx).await?;
            sqlx::query("UPDATE person_firm_role SET is_dri=true,updated_at=now() WHERE person_id=$1 AND firm_id=$2")
                .bind(person_id).bind(firm_id).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    let row = sqlx::query("SELECT id,person_id,firm_id,membership,is_dri,inserted_at,updated_at FROM person_firm_role WHERE person_id=$1 AND firm_id=$2")
        .bind(person_id).bind(firm_id).fetch_optional(pg.pool()).await?
        .ok_or(firms::FirmError::WriteReturnedNothing)?;
    membership_row(&row).map_err(firms::FirmError::Postgres)
}

pub async fn attach_brand(firm_id: Uuid, brand_key: &str) -> Result<(), firms::FirmError> {
    let pg = db().await?;
    if find_firm_on(&pg, firm_id).await?.is_none() {
        return Err(firms::FirmError::NoSuchFirm(firm_id));
    }
    let brand_exists = brand_key_exists_on(&pg, brand_key).await?;
    if !brand_exists {
        return Err(firms::FirmError::UnknownBrand(brand_key.to_string()));
    }
    let result = sqlx::query("INSERT INTO firm_brand (id,firm_id,brand_key) VALUES ($1,$2,$3)")
        .bind(Uuid::new_v4())
        .bind(firm_id)
        .bind(brand_key)
        .execute(pg.pool())
        .await;
    result.map(|_| ()).map_err(|error| {
        if error
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::constraint)
            .is_some_and(|name| {
                matches!(
                    name,
                    "firm_brand_brand_key_key" | "firm_brand_firm_id_brand_key_key"
                )
            })
        {
            firms::FirmError::DuplicateBrand
        } else {
            firms::FirmError::Postgres(TenancyError::Query(error))
        }
    })
}

pub async fn firm_brand_keys(firm_id: Uuid) -> Result<Vec<String>, TenancyError> {
    let pg = db().await?;
    sqlx::query_scalar("SELECT brand_key FROM firm_brand WHERE firm_id=$1 ORDER BY brand_key")
        .bind(firm_id)
        .fetch_all(pg.pool())
        .await
        .map_err(Into::into)
}

pub(crate) async fn visible_person_ids(firms: &[Uuid]) -> Result<Vec<Uuid>, TenancyError> {
    let pg = db().await?;
    sqlx::query_scalar("SELECT person_id FROM person_firm_role WHERE firm_id=ANY($1::uuid[]) UNION SELECT r.person_id FROM person_project_role r JOIN project p ON p.id=r.project_id WHERE p.firm_id=ANY($1::uuid[]) ORDER BY person_id")
        .bind(firms).fetch_all(pg.pool()).await.map_err(Into::into)
}

pub(crate) async fn backfill_unowned_projects(fallback: Option<Uuid>) -> Result<u64, TenancyError> {
    let pg = db().await?;
    Ok(sqlx::query("WITH owners AS (SELECT p.id,COALESCE(b.firm_id,$1::uuid) AS firm_id FROM project p LEFT JOIN firm_brand b ON b.brand_key=p.brand WHERE p.firm_id IS NULL) UPDATE project p SET firm_id=o.firm_id FROM owners o WHERE p.id=o.id AND p.firm_id IS NULL AND o.firm_id IS NOT NULL")
        .bind(fallback).execute(pg.pool()).await?.rows_affected())
}

pub async fn firm_for_brand_key(brand_key: &str) -> Result<Option<Uuid>, TenancyError> {
    let pg = db().await?;
    sqlx::query_scalar("SELECT firm_id FROM firm_brand WHERE brand_key=$1")
        .bind(brand_key)
        .fetch_optional(pg.pool())
        .await
        .map_err(Into::into)
}

pub async fn all_firm_brand_rows() -> Result<Vec<firms::FirmBrand>, TenancyError> {
    let pg = db().await?;
    sqlx::query(
        "SELECT id,firm_id,brand_key,inserted_at,updated_at FROM firm_brand ORDER BY brand_key",
    )
    .fetch_all(pg.pool())
    .await?
    .iter()
    .map(firm_brand_row)
    .collect()
}

pub async fn firm_brand_row_for_key(key: &str) -> Result<Option<firms::FirmBrand>, TenancyError> {
    let pg = db().await?;
    let row = sqlx::query(
        "SELECT id,firm_id,brand_key,inserted_at,updated_at FROM firm_brand WHERE brand_key=$1",
    )
    .bind(key)
    .fetch_optional(pg.pool())
    .await?;
    row.as_ref().map(firm_brand_row).transpose()
}

fn firm_brand_row(row: &sqlx::postgres::PgRow) -> Result<firms::FirmBrand, TenancyError> {
    Ok(firms::FirmBrand {
        id: row.try_get("id")?,
        firm_id: row.try_get("firm_id")?,
        brand_key: row.try_get("brand_key")?,
        inserted_at: time(row.try_get("inserted_at")?),
        updated_at: time(row.try_get("updated_at")?),
    })
}

pub async fn detach_brand(firm_id: Uuid, brand_key: &str) -> Result<(), firms::FirmError> {
    let pg = db().await?;
    sqlx::query("DELETE FROM firm_brand WHERE firm_id=$1 AND brand_key=$2")
        .bind(firm_id)
        .bind(brand_key)
        .execute(pg.pool())
        .await?;
    Ok(())
}

/// Move one Brand to another Firm in one transaction: the old `firm_brand`
/// row is removed, the `brand` row's owning Firm is re-pointed, and the
/// target Firm's row is created together, so a partial failure leaves the
/// old association intact. A move to the Firm that already wears the brand,
/// with the `brand` row already naming it, is a no-op. Authorization
/// happens in [`crate::firms::move_brand`] before this write runs.
pub async fn move_brand(brand_key: &str, target_firm_id: Uuid) -> Result<(), firms::FirmError> {
    move_brand_carrying(
        brand_key,
        target_firm_id,
        firms::CarriedProjects::Codes(&[]),
    )
    .await
}

/// [`move_brand`], re-owning the Projects `carried` names in the same
/// transaction. A Project wearing the Brand under another Firm that `carried`
/// does not name refuses the move with [`firms::FirmError::BrandHasProjects`],
/// as does a carried Project whose rows still bind it to its old Firm.
pub async fn move_brand_carrying(
    brand_key: &str,
    target_firm_id: Uuid,
    carried: firms::CarriedProjects<'_>,
) -> Result<(), firms::FirmError> {
    let pg = db().await?;
    let mut tx = pg.pool().begin().await?;
    let brand_id: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM brand WHERE brand_key=$1 FOR UPDATE")
            .bind(brand_key)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(brand_id) = brand_id else {
        return Err(firms::FirmError::UnknownBrand(brand_key.to_string()));
    };
    let target_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM firm WHERE id=$1)")
        .bind(target_firm_id)
        .fetch_one(&mut *tx)
        .await?;
    if !target_exists {
        return Err(firms::FirmError::NoSuchFirm(target_firm_id));
    }
    let worn_by: Option<Uuid> =
        sqlx::query_scalar("SELECT firm_id FROM firm_brand WHERE brand_key=$1")
            .bind(brand_key)
            .fetch_optional(&mut *tx)
            .await?;
    let owned_by: Option<Uuid> = sqlx::query_scalar("SELECT firm_id FROM brand WHERE id=$1")
        .bind(brand_id)
        .fetch_one(&mut *tx)
        .await?;
    // Historical Projects can predate the Firm/Brand foreign key and its registration.
    let stranded: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id,code FROM project WHERE brand=$1 AND firm_id IS DISTINCT FROM $2 FOR UPDATE",
    )
    .bind(brand_key)
    .bind(target_firm_id)
    .fetch_all(&mut *tx)
    .await?;
    if worn_by == Some(target_firm_id) && owned_by == Some(target_firm_id) && stranded.is_empty() {
        return Ok(());
    }
    if stranded.iter().any(|(_, code)| !carried.includes(code)) {
        return Err(firms::FirmError::BrandHasProjects);
    }
    let project_ids: Vec<Uuid> = stranded.into_iter().map(|(id, _)| id).collect();
    if worn_by.is_none() {
        sqlx::query("INSERT INTO firm_brand (id,firm_id,brand_key) VALUES ($1,$2,$3)")
            .bind(Uuid::new_v4())
            .bind(target_firm_id)
            .bind(brand_key)
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                if error
                    .as_database_error()
                    .and_then(sqlx::error::DatabaseError::constraint)
                    .is_some_and(|name| {
                        matches!(
                            name,
                            "firm_brand_brand_key_key" | "firm_brand_firm_id_brand_key_key"
                        )
                    })
                {
                    firms::FirmError::DuplicateBrand
                } else {
                    firms::FirmError::Postgres(TenancyError::Query(error))
                }
            })?;
    }
    // One statement, so every foreign-key check runs after the seat, the
    // Brand row, and the carried Projects (cascading to their Matter Pages
    // and caption) all name the target Firm.
    sqlx::query(
        "WITH seat AS (UPDATE firm_brand SET firm_id=$2, updated_at=now() WHERE brand_key=$1 \
         RETURNING id), owner AS (UPDATE brand SET firm_id=$2, updated_at=now() WHERE id=$3 \
         RETURNING id) UPDATE project SET firm_id=$2 WHERE id=ANY($4)",
    )
    .bind(brand_key)
    .bind(target_firm_id)
    .bind(brand_id)
    .bind(&project_ids)
    .execute(&mut *tx)
    .await
    .map_err(|error| {
        if error
            .as_database_error()
            .is_some_and(|db| db.code().as_deref() == Some("23503"))
        {
            firms::FirmError::BrandHasProjects
        } else {
            firms::FirmError::Postgres(TenancyError::Query(error))
        }
    })?;
    tx.commit().await?;
    Ok(())
}

async fn membership_query(
    sql: &'static str,
    id: Uuid,
) -> Result<Vec<firms::PersonFirmRole>, TenancyError> {
    let pg = db().await?;
    sqlx::query(sql)
        .bind(id)
        .fetch_all(pg.pool())
        .await?
        .iter()
        .map(membership_row)
        .collect()
}

fn membership_row(row: &sqlx::postgres::PgRow) -> Result<firms::PersonFirmRole, TenancyError> {
    let membership = firms::FirmMembership::parse(&row.try_get::<String, _>("membership")?)
        .ok_or(TenancyError::InvalidRow)?;
    Ok(firms::PersonFirmRole {
        id: row.try_get("id")?,
        person_id: row.try_get("person_id")?,
        firm_id: row.try_get("firm_id")?,
        membership,
        is_dri: row.try_get("is_dri")?,
        inserted_at: time(row.try_get("inserted_at")?),
        updated_at: time(row.try_get("updated_at")?),
    })
}

/// Read a Brand by id from the authoritative store.
pub async fn find_brand(id: Uuid) -> Result<Option<brands::Brand>, TenancyError> {
    let pg = db().await?;
    let row = sqlx::query("SELECT id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at FROM brand WHERE id=$1")
        .bind(id).fetch_optional(pg.pool()).await?;
    row.as_ref().map(brand).transpose()
}

pub async fn brand_by_key(key: &str) -> Result<Option<brands::Brand>, TenancyError> {
    let pg = db().await?;
    let row = sqlx::query("SELECT id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at FROM brand WHERE brand_key=$1 LIMIT 1")
        .bind(key).fetch_optional(pg.pool()).await?;
    row.as_ref().map(brand).transpose()
}

pub(crate) async fn brand_key_exists(key: &str) -> Result<bool, TenancyError> {
    brand_key_exists_on(&db().await?, key).await
}

async fn brand_key_exists_on(
    pg: &crate::postgres::PostgresDb,
    key: &str,
) -> Result<bool, TenancyError> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM brand WHERE brand_key=$1)")
        .bind(key)
        .fetch_one(pg.pool())
        .await
        .map_err(Into::into)
}

pub async fn brands_for_firm(firm_id: Uuid) -> Result<Vec<brands::Brand>, TenancyError> {
    brand_list(BrandScope::Firm(firm_id)).await
}

pub async fn create_brand(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    input: &brands::NewBrand,
) -> Result<brands::Brand, brands::BrandError> {
    let person_id = actor_person_id.ok_or(brands::BrandError::NotAuthorized)?;
    let pg = db().await?;
    create_brand_on(&pg, actor_role, person_id, input).await
}

pub(crate) async fn create_brand_on(
    pg: &crate::postgres::PostgresDb,
    actor_role: crate::persons::Role,
    person_id: Uuid,
    input: &brands::NewBrand,
) -> Result<brands::Brand, brands::BrandError> {
    let firm_id = input.firm_id.ok_or(brands::BrandError::FirmRequired)?;
    if actor_role == crate::persons::Role::Client {
        return Err(brands::BrandError::NotAuthorized);
    }
    let firm_row = sqlx::query("SELECT entity_id FROM firm WHERE id=$1")
        .bind(firm_id)
        .fetch_optional(pg.pool())
        .await?
        .ok_or(brands::BrandError::NoSuchFirm(firm_id))?;
    let entity_id: Option<Uuid> = firm_row.try_get("entity_id")?;
    let legal_entity = if let Some(id) = entity_id {
        sqlx::query_scalar::<_, String>("SELECT name FROM entity WHERE id=$1")
            .bind(id)
            .fetch_optional(pg.pool())
            .await?
    } else {
        None
    };
    let authorized: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM person_firm_role WHERE person_id=$1 AND firm_id=$2 AND membership='admin' AND is_dri)")
        .bind(person_id).bind(firm_id).fetch_one(pg.pool()).await?;
    if !authorized {
        return Err(brands::BrandError::NotAuthorized);
    }
    let row = sqlx::query("INSERT INTO brand (id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity) VALUES ($1,$2,$3,$4,$5,$6,$7,true,$8) RETURNING id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at")
        .bind(Uuid::new_v4()).bind(&input.name).bind(&input.key).bind(firm_id)
        .bind(&input.primary_color).bind(&input.accent_color).bind(&input.typeface).bind(legal_entity)
        .fetch_one(pg.pool()).await.map_err(map_brand_write)?;
    brand(&row).map_err(brands::BrandError::Postgres)
}

pub async fn seed_brand(
    input: &brands::NewBrand,
    website_url: Option<&str>,
) -> Result<brands::Brand, brands::BrandError> {
    let firm_id = input.firm_id.ok_or(brands::BrandError::FirmRequired)?;
    let pg = db().await?;
    let firm_row = sqlx::query("SELECT entity_id FROM firm WHERE id=$1")
        .bind(firm_id)
        .fetch_optional(pg.pool())
        .await?
        .ok_or(brands::BrandError::NoSuchFirm(firm_id))?;
    let entity_id: Option<Uuid> = firm_row.try_get("entity_id")?;
    let legal_entity = if let Some(id) = entity_id {
        sqlx::query_scalar::<_, String>("SELECT name FROM entity WHERE id=$1")
            .bind(id)
            .fetch_optional(pg.pool())
            .await?
    } else {
        None
    };
    if let Some(existing) = brand_by_key(&input.key).await? {
        // The compiled seed names the firm and the brand. Lock the brand and
        // its seat, then point both at that firm. An existing website URL stays.
        let mut tx = pg.pool().begin().await?;
        sqlx::query("SELECT id FROM brand WHERE id=$1 FOR UPDATE")
            .bind(existing.id)
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query("SELECT firm_id FROM firm_brand WHERE brand_key=$1 FOR UPDATE")
            .bind(&input.key)
            .fetch_optional(&mut *tx)
            .await?;
        let row = sqlx::query("UPDATE brand SET firm_id=$2,primary_color=$3,accent_color=$4,typeface=$5,legal_entity=$6,name=$7,updated_at=now() WHERE id=$1 RETURNING id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at")
            .bind(existing.id).bind(firm_id).bind(&input.primary_color).bind(&input.accent_color).bind(&input.typeface).bind(&legal_entity).bind(&input.name)
            .fetch_one(&mut *tx).await.map_err(map_brand_write)?;
        sqlx::query("DELETE FROM firm_brand WHERE brand_key=$1 AND firm_id<>$2")
            .bind(&input.key)
            .bind(firm_id)
            .execute(&mut *tx)
            .await?;
        let seated: Option<Uuid> =
            sqlx::query_scalar("SELECT firm_id FROM firm_brand WHERE brand_key=$1")
                .bind(&input.key)
                .fetch_optional(&mut *tx)
                .await?;
        if seated.is_none() {
            sqlx::query("INSERT INTO firm_brand (id,firm_id,brand_key) VALUES ($1,$2,$3)")
                .bind(Uuid::new_v4())
                .bind(firm_id)
                .bind(&input.key)
                .execute(&mut *tx)
                .await
                .map_err(|error| {
                    if error
                        .as_database_error()
                        .and_then(sqlx::error::DatabaseError::constraint)
                        .is_some_and(|name| {
                            matches!(
                                name,
                                "firm_brand_brand_key_key" | "firm_brand_firm_id_brand_key_key"
                            )
                        })
                    {
                        brands::BrandError::DuplicateKey
                    } else {
                        brands::BrandError::Postgres(TenancyError::Query(error))
                    }
                })?;
        }
        tx.commit().await?;
        return brand(&row).map_err(brands::BrandError::Postgres);
    }
    let website_url = website_url
        .map(crate::brand_domains::canonical_website_url)
        .transpose()?;
    let row = sqlx::query("INSERT INTO brand (id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,website_url) VALUES ($1,$2,$3,$4,$5,$6,$7,true,$8,$9) RETURNING id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at")
        .bind(Uuid::new_v4()).bind(&input.name).bind(&input.key).bind(firm_id)
        .bind(&input.primary_color).bind(&input.accent_color).bind(&input.typeface).bind(legal_entity).bind(website_url)
        .fetch_one(pg.pool()).await.map_err(map_brand_write)?;
    brand(&row).map_err(brands::BrandError::Postgres)
}

fn map_brand_write(error: sqlx::Error) -> brands::BrandError {
    match error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::constraint)
    {
        Some("brand_name") => brands::BrandError::DuplicateName,
        Some("brand_brand_key_key") => brands::BrandError::DuplicateKey,
        _ => brands::BrandError::Postgres(TenancyError::Query(error)),
    }
}

pub async fn update_brand(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    brand_id: Uuid,
    input: &brands::BrandEdit,
) -> Result<brands::Brand, brands::BrandError> {
    let pg = db().await?;
    update_brand_on(&pg, actor_role, actor_person_id, brand_id, input).await
}

pub(crate) async fn update_brand_on(
    pg: &crate::postgres::PostgresDb,
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    brand_id: Uuid,
    input: &brands::BrandEdit,
) -> Result<brands::Brand, brands::BrandError> {
    let existing = find_brand_on(pg, brand_id)
        .await?
        .ok_or(brands::BrandError::NoSuchBrand(brand_id))?;
    authorize_brand_edit(pg.pool(), actor_role, actor_person_id, existing.firm_id).await?;
    if input.name.is_none()
        && input.primary_color.is_none()
        && input.accent_color.is_none()
        && input.typeface.is_none()
        && input.font_family.is_none()
    {
        return Ok(existing);
    }
    let row = sqlx::query("UPDATE brand SET name=CASE WHEN $2 THEN $3 ELSE name END, primary_color=CASE WHEN $4 THEN $5 ELSE primary_color END, accent_color=CASE WHEN $6 THEN $7 ELSE accent_color END, typeface=CASE WHEN $8 THEN $9 ELSE typeface END, font_family=CASE WHEN $10 THEN $11 ELSE font_family END, updated_at=now() WHERE id=$1 RETURNING id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at")
        .bind(brand_id)
        .bind(input.name.is_some()).bind(input.name.as_deref())
        .bind(input.primary_color.is_some()).bind(input.primary_color.as_ref().and_then(Option::as_deref))
        .bind(input.accent_color.is_some()).bind(input.accent_color.as_ref().and_then(Option::as_deref))
        .bind(input.typeface.is_some()).bind(input.typeface.as_ref().and_then(Option::as_deref))
        .bind(input.font_family.is_some()).bind(input.font_family.as_ref().and_then(Option::as_deref))
        .fetch_one(pg.pool()).await.map_err(|error| {
            if error.as_database_error().and_then(sqlx::error::DatabaseError::constraint) == Some("brand_name") {
                brands::BrandError::DuplicateName
            } else { brands::BrandError::Postgres(TenancyError::Query(error)) }
        })?;
    brand(&row).map_err(brands::BrandError::Postgres)
}

pub async fn set_brand_logo(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    brand_id: Uuid,
    object_key: &str,
    content_type: &str,
) -> Result<brands::Brand, brands::BrandError> {
    let pg = db().await?;
    let existing = find_brand_on(&pg, brand_id)
        .await?
        .ok_or(brands::BrandError::NoSuchBrand(brand_id))?;
    authorize_brand_edit(pg.pool(), actor_role, actor_person_id, existing.firm_id).await?;
    let row = sqlx::query("UPDATE brand SET logo_object_key=$2,logo_content_type=$3,updated_at=now() WHERE id=$1 RETURNING id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at")
        .bind(brand_id).bind(object_key).bind(content_type).fetch_one(pg.pool()).await?;
    brand(&row).map_err(brands::BrandError::Postgres)
}

pub(crate) async fn set_brand_publication_defaults(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    brand_id: Uuid,
    defaults: Option<brands::PublicationDefaults>,
) -> Result<(), brands::BrandError> {
    let pg = db().await?;
    let existing = find_brand_on(&pg, brand_id)
        .await?
        .ok_or(brands::BrandError::NoSuchBrand(brand_id))?;
    authorize_brand_edit(pg.pool(), actor_role, actor_person_id, existing.firm_id).await?;
    let updated = sqlx::query(
        "UPDATE brand SET publication_default_time = $2, publication_default_zone = $3, \
         updated_at = now() WHERE id = $1 AND firm_id IS NOT DISTINCT FROM $4",
    )
    .bind(brand_id)
    .bind(defaults.map(|settings| settings.local_time))
    .bind(defaults.map(|settings| settings.time_zone.name()))
    .bind(existing.firm_id)
    .execute(pg.pool())
    .await?;
    if updated.rows_affected() == 0 {
        return Err(brands::BrandError::NotAuthorized);
    }
    Ok(())
}

pub async fn set_brand_font(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    brand_id: Uuid,
    family: &str,
    object_key: &str,
    licence: &str,
) -> Result<brands::Brand, brands::BrandError> {
    let pg = db().await?;
    let existing = find_brand_on(&pg, brand_id)
        .await?
        .ok_or(brands::BrandError::NoSuchBrand(brand_id))?;
    authorize_brand_edit(pg.pool(), actor_role, actor_person_id, existing.firm_id).await?;
    let row = sqlx::query("UPDATE brand SET font_family=$2,font_object_key=$3,font_licence=$4,updated_at=now() WHERE id=$1 RETURNING id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at")
        .bind(brand_id).bind(family).bind(object_key).bind(licence).fetch_one(pg.pool()).await?;
    brand(&row).map_err(brands::BrandError::Postgres)
}

pub async fn set_brand_website(
    brand_id: Uuid,
    website_url: Option<&str>,
) -> Result<brands::Brand, brands::BrandError> {
    let pg = db().await?;
    let website_url = website_url
        .map(crate::brand_domains::canonical_website_url)
        .transpose()?;
    let row = sqlx::query("UPDATE brand SET website_url=$2,updated_at=now() WHERE id=$1 RETURNING id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at")
        .bind(brand_id).bind(website_url).fetch_optional(pg.pool()).await?
        .ok_or(brands::BrandError::NoSuchBrand(brand_id))?;
    brand(&row).map_err(brands::BrandError::Postgres)
}

pub async fn delete_brand(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    brand_id: Uuid,
) -> Result<(), brands::BrandError> {
    let pg = db().await?;
    delete_brand_on(&pg, actor_role, actor_person_id, brand_id).await
}

pub(crate) async fn delete_brand_on(
    pg: &crate::postgres::PostgresDb,
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    brand_id: Uuid,
) -> Result<(), brands::BrandError> {
    let existing = find_brand_on(pg, brand_id)
        .await?
        .ok_or(brands::BrandError::NoSuchBrand(brand_id))?;
    authorize_brand_edit(pg.pool(), actor_role, actor_person_id, existing.firm_id).await?;
    let referenced: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM firm_brand WHERE brand_key=$1) OR EXISTS(SELECT 1 FROM project WHERE brand=$1)")
        .bind(&existing.key).fetch_one(pg.pool()).await?;
    if referenced {
        return Err(brands::BrandError::StillReferenced);
    }
    sqlx::query("DELETE FROM brand WHERE id=$1")
        .bind(brand_id)
        .execute(pg.pool())
        .await?;
    Ok(())
}

pub(crate) async fn find_brand_on(
    pg: &crate::postgres::PostgresDb,
    id: Uuid,
) -> Result<Option<brands::Brand>, TenancyError> {
    let row = sqlx::query("SELECT id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at FROM brand WHERE id=$1")
        .bind(id).fetch_optional(pg.pool()).await?;
    row.as_ref().map(brand).transpose()
}

async fn authorize_brand_edit(
    pool: &sqlx::PgPool,
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    firm_id: Option<Uuid>,
) -> Result<(), brands::BrandError> {
    if firm_id.is_none() {
        return if actor_role == crate::persons::Role::Owner {
            Ok(())
        } else {
            Err(brands::BrandError::NotAuthorized)
        };
    }
    if actor_role == crate::persons::Role::Owner {
        return Ok(());
    }
    if actor_role == crate::persons::Role::Client {
        return Err(brands::BrandError::NotAuthorized);
    }
    let person_id = actor_person_id.ok_or(brands::BrandError::NotAuthorized)?;
    let firm_id = firm_id.unwrap();
    let authorized: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM person_firm_role WHERE person_id=$1 AND firm_id=$2 AND membership='admin' AND is_dri)")
        .bind(person_id).bind(firm_id).fetch_one(pool).await?;
    if authorized {
        Ok(())
    } else {
        Err(brands::BrandError::NotAuthorized)
    }
}

pub async fn system_brands() -> Result<Vec<brands::Brand>, TenancyError> {
    brand_list(BrandScope::Vacant).await
}

pub async fn all_firm_brands() -> Result<Vec<brands::Brand>, TenancyError> {
    brand_list(BrandScope::Seated).await
}

pub async fn brand_for_actor(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
    key: &str,
) -> Result<brands::Brand, brands::BrandError> {
    let brand = brand_by_key(key)
        .await?
        .ok_or(brands::BrandError::NoSuchBrand(Uuid::nil()))?;
    let pg = db().await?;
    authorize_brand_edit(pg.pool(), actor_role, actor_person_id, brand.firm_id).await?;
    Ok(brand)
}

pub async fn visible_brands_for_actor(
    actor_role: crate::persons::Role,
    actor_person_id: Option<Uuid>,
) -> Result<Vec<brands::Brand>, TenancyError> {
    let mut brands = match actor_role {
        crate::persons::Role::Owner => {
            let mut rows = system_brands().await?;
            rows.extend(all_firm_brands().await?);
            rows
        }
        crate::persons::Role::Admin => {
            let mut rows = system_brands().await?;
            if let Some(person_id) = actor_person_id {
                let pg = db().await?;
                let ids: Vec<Uuid> = sqlx::query_scalar("SELECT firm_id FROM person_firm_role WHERE person_id=$1 AND membership='admin' AND is_dri ORDER BY firm_id")
                    .bind(person_id).fetch_all(pg.pool()).await?;
                for id in ids {
                    rows.extend(brands_for_firm(id).await?);
                }
            }
            rows
        }
        _ => Vec::new(),
    };
    brands.sort_by(|left, right| left.name.cmp(&right.name).then(left.id.cmp(&right.id)));
    Ok(brands)
}

enum BrandScope {
    Firm(Uuid),
    Vacant,
    Seated,
}

async fn brand_list(scope: BrandScope) -> Result<Vec<brands::Brand>, TenancyError> {
    let pg = db().await?;
    let rows = match scope {
        BrandScope::Firm(id) => sqlx::query("SELECT id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at FROM brand WHERE firm_id=$1 ORDER BY name,id").bind(id).fetch_all(pg.pool()).await?,
        BrandScope::Vacant => sqlx::query("SELECT id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at FROM brand WHERE firm_id IS NULL ORDER BY name,id").fetch_all(pg.pool()).await?,
        BrandScope::Seated => sqlx::query("SELECT id,name,brand_key,firm_id,primary_color,accent_color,typeface,is_law_firm,legal_entity,logo_object_key,logo_content_type,font_family,font_object_key,font_licence,website_url,inserted_at,updated_at FROM brand WHERE firm_id IS NOT NULL ORDER BY name,id").fetch_all(pg.pool()).await?,
    };
    rows.iter().map(brand).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn unseated_brand(pg: &crate::postgres::PostgresDb, key: &str) -> Uuid {
        sqlx::query_scalar("INSERT INTO brand (name,brand_key) VALUES ($1,$2) RETURNING id")
            .bind(format!("Synthetic {key}"))
            .bind(key)
            .fetch_one(pg.pool())
            .await
            .unwrap()
    }

    async fn seat(pg: &crate::postgres::PostgresDb, key: &str) -> Option<Uuid> {
        sqlx::query_scalar("SELECT firm_id FROM firm_brand WHERE brand_key=$1")
            .bind(key)
            .fetch_optional(pg.pool())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn firm_guards_keep_a_firm_with_projects_and_refuse_an_admin_demoting_themselves() {
        crate::test_support::with_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (person, notation, _) = crate::postgres::fixtures::workflow_fixture(&pg).await;
            let (firm, _) = crate::postgres::fixtures::firm_for_notation(&pg, notation).await;
            let owner = crate::persons::Role::Owner;

            let kept = delete_firm(owner, None, firm).await;
            assert!(matches!(kept, Err(firms::FirmError::FirmOwnsProjects(id)) if id == firm));

            let missing = Uuid::new_v4();
            let lawyer = firms::FirmMembership::Lawyer;
            let nowhere = update_membership(owner, None, person, missing, lawyer).await;
            assert!(matches!(nowhere, Err(firms::FirmError::NoSuchFirm(id)) if id == missing));

            sqlx::query(
                "INSERT INTO person_firm_role (person_id, firm_id, membership) VALUES ($1, $2, 'admin')",
            )
            .bind(person)
            .bind(firm)
            .execute(pg.pool())
            .await
            .unwrap();
            let own = demote_admin(owner, Some(person), person, firm).await;
            assert!(matches!(own, Err(firms::FirmError::NotAuthorized)));
        })
        .await;
    }

    #[tokio::test]
    async fn a_brand_without_a_seat_gains_one_when_moved() {
        crate::test_support::with_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (_, notation, _) = crate::postgres::fixtures::workflow_fixture(&pg).await;
            let (firm, _) = crate::postgres::fixtures::firm_for_notation(&pg, notation).await;
            let suffix = Uuid::new_v4().simple().to_string();

            let moved_key = format!("moved-{suffix}");
            let moved = unseated_brand(&pg, &moved_key).await;
            move_brand(&moved_key, firm).await.unwrap();
            assert_eq!(seat(&pg, &moved_key).await, Some(firm));
            let owner: Option<Uuid> = sqlx::query_scalar("SELECT firm_id FROM brand WHERE id=$1")
                .bind(moved)
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(owner, Some(firm));
            move_brand(&moved_key, firm).await.unwrap();
        })
        .await;
    }

    /// Another writer can take a Brand's seat between the check and the insert.
    /// The loser learns the Brand is taken, and any other refusal stays an error.
    #[tokio::test]
    async fn a_brand_seat_taken_during_the_write_is_reported_as_taken() {
        crate::test_support::with_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (_, notation, _) = crate::postgres::fixtures::workflow_fixture(&pg).await;
            let (firm, _) = crate::postgres::fixtures::firm_for_notation(&pg, notation).await;
            let key = format!("raced-{}", Uuid::new_v4().simple());
            let id = unseated_brand(&pg, &key).await;
            let input = brands::NewBrand {
                name: format!("Synthetic {key}"),
                key: key.clone(),
                firm_id: Some(firm),
                primary_color: None,
                accent_color: None,
                typeface: None,
            };
            for (code, constraint, taken) in [
                ("unique_violation", "firm_brand_brand_key_key", true),
                ("check_violation", "synthetic", false),
            ] {
                sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                    "CREATE OR REPLACE FUNCTION raced_seat() RETURNS trigger LANGUAGE plpgsql AS \
                     $$ BEGIN RAISE EXCEPTION USING ERRCODE='{code}', CONSTRAINT='{constraint}'; \
                     END $$; CREATE OR REPLACE TRIGGER raced_seat BEFORE INSERT ON firm_brand \
                     FOR EACH ROW EXECUTE FUNCTION raced_seat()"
                )))
                .execute(pg.pool())
                .await
                .unwrap();
                let moved = move_brand(&key, firm).await.unwrap_err();
                assert_eq!(matches!(moved, firms::FirmError::DuplicateBrand), taken);
                let seeded = seed_brand(&input, None).await.unwrap_err();
                assert_eq!(matches!(seeded, brands::BrandError::DuplicateKey), taken);
                let owner: Option<Uuid> =
                    sqlx::query_scalar("SELECT firm_id FROM brand WHERE id=$1")
                        .bind(id)
                        .fetch_one(pg.pool())
                        .await
                        .unwrap();
                assert_eq!((owner, seat(&pg, &key).await), (None, None));
            }
        })
        .await;
    }
}
