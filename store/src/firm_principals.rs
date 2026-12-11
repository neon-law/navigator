//! A firm's principals: its owners or managing members, the only people who set or change rates for the firm's people,
//! a rate typed on a single time entry included (Waleed, 2026-12-05). It is a per-firm designation on the membership,
//! not a deployment tier and not a list of names, so each firm using Navigator controls its own rates. The release that
//! added principals made every admin member one; a new firm starts with its Admin DRI. A principal names the others,
//! and a firm always keeps at least one.

use std::collections::HashSet;

use sqlx::Row;
use uuid::Uuid;

use crate::postgres::tenancy::{db, TenancyError};

/// Why a principal designation was refused.
#[derive(Debug, thiserror::Error)]
pub enum PrincipalError {
    #[error("only a principal of this firm can name or remove its principals")]
    NotAllowed,
    #[error("a principal must be a member of the firm")]
    NotAMember,
    #[error("a firm keeps at least one principal")]
    LastPrincipal,
    #[error(transparent)]
    Tenancy(#[from] TenancyError),
    #[error(transparent)]
    Query(#[from] sqlx::Error),
}

/// The firm's principals.
///
/// # Errors
/// The read fails.
pub async fn principals(firm_id: Uuid) -> Result<Vec<Uuid>, PrincipalError> {
    let pg = db().await?;
    Ok(sqlx::query_scalar(
        "SELECT person_id FROM person_firm_role WHERE firm_id=$1 AND is_principal ORDER BY inserted_at, person_id",
    )
    .bind(firm_id)
    .fetch_all(pg.pool())
    .await?)
}

/// The firms where this person is a principal.
///
/// # Errors
/// The read fails.
pub async fn principal_firm_ids(person_id: Uuid) -> Result<HashSet<Uuid>, PrincipalError> {
    let pg = db().await?;
    Ok(sqlx::query_scalar(
        "SELECT firm_id FROM person_firm_role WHERE person_id=$1 AND is_principal",
    )
    .bind(person_id)
    .fetch_all(pg.pool())
    .await?
    .into_iter()
    .collect())
}

/// Name or remove one of a firm's principals. Only a principal of that firm may; the person must be a member; and the
/// firm's last principal stays.
///
/// # Errors
/// [`PrincipalError::NotAllowed`], [`PrincipalError::NotAMember`], [`PrincipalError::LastPrincipal`], or a database
/// failure.
pub async fn set_principal(
    actor: Uuid,
    firm_id: Uuid,
    person_id: Uuid,
    principal: bool,
) -> Result<(), PrincipalError> {
    let pg = db().await?;
    let mut tx = pg.pool().begin().await?;
    // Serialize changes to one firm's principals, so two removals cannot leave it with none.
    sqlx::query("SELECT id FROM firm WHERE id=$1 FOR UPDATE")
        .bind(firm_id)
        .execute(&mut *tx)
        .await?;
    let rows = sqlx::query("SELECT person_id, is_principal FROM person_firm_role WHERE firm_id=$1")
        .bind(firm_id)
        .fetch_all(&mut *tx)
        .await?;
    let principal_of = |id: Uuid| {
        rows.iter()
            .any(|row| row.get::<Uuid, _>("person_id") == id && row.get::<bool, _>("is_principal"))
    };
    if !principal_of(actor) {
        return Err(PrincipalError::NotAllowed);
    }
    if !rows
        .iter()
        .any(|row| row.get::<Uuid, _>("person_id") == person_id)
    {
        return Err(PrincipalError::NotAMember);
    }
    let remaining = rows
        .iter()
        .filter(|row| row.get::<bool, _>("is_principal"))
        .filter(|row| principal || row.get::<Uuid, _>("person_id") != person_id)
        .count();
    if remaining == 0 {
        return Err(PrincipalError::LastPrincipal);
    }
    sqlx::query(
        "UPDATE person_firm_role SET is_principal=$3, updated_at=now() \
         WHERE firm_id=$1 AND person_id=$2 AND is_principal<>$3",
    )
    .bind(firm_id)
    .bind(person_id)
    .bind(principal)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The firm's people a rate can be set for: its members and everyone on the firm side of its matters (not the client
/// or the other side), with each one's membership when they have one.
///
/// # Errors
/// The read fails.
pub async fn rate_people(firm_id: Uuid) -> Result<Vec<RatePerson>, PrincipalError> {
    let pg = db().await?;
    Ok(sqlx::query(
        "SELECT p.id, p.name, m.membership, COALESCE(m.is_principal, false) AS is_principal \
         FROM person p \
         LEFT JOIN person_firm_role m ON m.person_id=p.id AND m.firm_id=$1 \
         WHERE m.id IS NOT NULL OR EXISTS ( \
             SELECT 1 FROM person_project_role r JOIN project j ON j.id=r.project_id \
             WHERE r.person_id=p.id AND j.firm_id=$1 AND r.participation NOT IN ('client','counterparty')) \
         ORDER BY p.name, p.id",
    )
    .bind(firm_id)
    .fetch_all(pg.pool())
    .await?
    .iter()
    .map(|row| RatePerson {
        id: row.get("id"),
        name: row.get("name"),
        membership: row.get("membership"),
        principal: row.get("is_principal"),
    })
    .collect())
}

/// One of a firm's people on its Rates page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RatePerson {
    pub id: Uuid,
    pub name: String,
    /// `admin`, `lawyer` or `clerk`; `None` for someone who works on the firm's matters without a membership.
    pub membership: Option<String>,
    pub principal: bool,
}

/// Whether `actor` may set `person`'s rate: on a matter, as a principal of the matter's firm, for someone on that
/// firm's side, or as a Lawyer DRI of the matter, for its own lawyers and clerks; firm-wide (`project` `None`), as a
/// principal of a firm the person works for.
///
/// # Errors
/// The read fails.
pub async fn may_set_rate(
    actor: Uuid,
    person: Uuid,
    project: Option<Uuid>,
) -> Result<bool, PrincipalError> {
    let pg = db().await?;
    let firms: Vec<Uuid> = match project {
        Some(project_id) => {
            if lead_sets_matter_rate(&pg, actor, person, project_id).await? {
                return Ok(true);
            }
            sqlx::query_scalar("SELECT firm_id FROM project WHERE id=$1 AND firm_id IS NOT NULL")
                .bind(project_id)
                .fetch_all(pg.pool())
                .await?
        }
        None => principal_firm_ids(actor).await?.into_iter().collect(),
    };
    for firm_id in firms {
        if !principal_firm_ids(actor).await?.contains(&firm_id) {
            continue;
        }
        if rate_people(firm_id).await?.iter().any(|p| p.id == person) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A matter's lead attorney prices its own team: a Lawyer DRI sets the matter rate of anyone on the matter's firm
/// side, clerks and lawyers alike, never the client or the other side.
async fn lead_sets_matter_rate(
    pg: &crate::postgres::PostgresDb,
    actor: Uuid,
    person: Uuid,
    project_id: Uuid,
) -> Result<bool, PrincipalError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM person_project_role lead JOIN person_project_role team \
             ON team.project_id=lead.project_id \
         WHERE lead.project_id=$1 AND lead.person_id=$2 AND lead.is_lawyer_dri \
           AND team.person_id=$3 AND team.participation NOT IN ('client','counterparty') AND NOT team.is_client_dri)",
    )
    .bind(project_id)
    .bind(actor)
    .bind(person)
    .fetch_one(pg.pool())
    .await?)
}

/// Whether `actor` may type a rate on a single time entry on this matter: only a principal of its firm.
///
/// # Errors
/// The read fails.
pub async fn may_price_entry(actor: Uuid, project_id: Uuid) -> Result<bool, PrincipalError> {
    let pg = db().await?;
    let firm: Option<Uuid> = sqlx::query("SELECT firm_id FROM project WHERE id=$1")
        .bind(project_id)
        .fetch_optional(pg.pool())
        .await?
        .and_then(|row| row.get("firm_id"));
    Ok(match firm {
        Some(firm_id) => principal_firm_ids(actor).await?.contains(&firm_id),
        None => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two firms; `lead` is the first firm's DRI, `partner` another admin there, `paralegal` a clerk, `contract` an
    /// outside lawyer on one of its matters, and `client` that matter's client. `other` is a principal of the second
    /// firm only.
    async fn seeded() -> ([Uuid; 6], Uuid, Uuid, Uuid) {
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        let [lead, partner, paralegal, contract, client, other, firm, elsewhere, entity] =
            std::array::from_fn(|_| Uuid::now_v7());
        let seed = format!(
            "INSERT INTO person (id,name,email) VALUES \
               ('{lead}','Lead','{lead}@example.com'), ('{partner}','Partner','{partner}@example.com'), \
               ('{paralegal}','Paralegal','{paralegal}@example.com'), ('{contract}','Contract','{contract}@example.com'), \
               ('{client}','Client','{client}@example.com'), ('{other}','Other','{other}@example.com'); \
             INSERT INTO firm (id,name,slug,status) VALUES ('{firm}','{firm}','{firm}','active'), \
               ('{elsewhere}','{elsewhere}','{elsewhere}','active'); \
             INSERT INTO person_firm_role (person_id,firm_id,membership,is_dri,is_principal) VALUES \
               ('{lead}','{firm}','admin',true,true), ('{partner}','{firm}','admin',false,false), \
               ('{paralegal}','{firm}','clerk',false,false), ('{other}','{elsewhere}','admin',true,true); \
             INSERT INTO entity_type (id,name) VALUES ('{entity}','Type {entity}'); \
             INSERT INTO jurisdiction (id,name) VALUES ('{entity}','Jurisdiction {entity}'); \
             INSERT INTO entity (id,name,entity_type_id,jurisdiction_id) VALUES ('{entity}','Entity','{entity}','{entity}'); \
             INSERT INTO project (id,code,name,status,entity_id,firm_id) \
               VALUES ('{entity}','m-{entity}','Matter','active','{entity}','{firm}'); \
             INSERT INTO person_project_role (person_id,project_id,participation) VALUES \
               ('{contract}','{entity}','lawyer'), ('{client}','{entity}','client');"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(seed))
            .execute(pg.pool())
            .await
            .unwrap();
        (
            [lead, partner, paralegal, contract, client, other],
            firm,
            elsewhere,
            entity,
        )
    }

    #[tokio::test]
    async fn only_a_firms_principals_set_its_peoples_rates() {
        crate::test_support::with_postgres(async {
            let ([lead, partner, paralegal, contract, client, other], firm, _, matter) =
                seeded().await;
            let people: Vec<_> = rate_people(firm).await.unwrap();
            let names: Vec<_> = people.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(
                names,
                ["Contract", "Lead", "Paralegal", "Partner"],
                "firm members and contract lawyers, never the client"
            );
            for person in [lead, partner, paralegal, contract] {
                assert!(may_set_rate(lead, person, None).await.unwrap());
                assert!(may_set_rate(lead, person, Some(matter)).await.unwrap());
            }
            assert!(!may_set_rate(lead, client, None).await.unwrap());
            // An admin who is not a principal sets no rate, not even their own; nor does another firm's principal.
            for actor in [partner, paralegal] {
                assert!(!may_set_rate(actor, actor, None).await.unwrap());
            }
            assert!(!may_set_rate(other, paralegal, None).await.unwrap());
            assert!(
                may_set_rate(other, other, None).await.unwrap(),
                "a principal of their own firm"
            );
            for actor in [partner, paralegal, other] {
                assert!(!may_set_rate(actor, paralegal, Some(matter)).await.unwrap());
                assert!(!may_price_entry(actor, matter).await.unwrap());
            }
            assert!(may_price_entry(lead, matter).await.unwrap());
        })
        .await;
    }

    #[tokio::test]
    async fn a_matters_lead_attorney_sets_its_clerks_and_lawyers_rates_there_only() {
        crate::test_support::with_postgres(async {
            let ([lead, partner, paralegal, contract, client, _], _, _, matter) = seeded().await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::query(
                "INSERT INTO person_project_role (person_id,project_id,participation,is_lawyer_dri) \
                 VALUES ($1,$3,'lawyer',true), ($2,$3,'clerk',false)",
            )
            .bind(partner)
            .bind(paralegal)
            .bind(matter)
            .execute(pg.pool())
            .await
            .unwrap();
            for person in [partner, paralegal, contract] {
                assert!(may_set_rate(partner, person, Some(matter)).await.unwrap());
            }
            assert!(!may_set_rate(partner, client, Some(matter)).await.unwrap());
            assert!(
                !may_set_rate(partner, paralegal, None).await.unwrap(),
                "a lead attorney is no principal: firm-wide rates stay theirs"
            );
            assert!(
                !may_set_rate(contract, paralegal, Some(matter)).await.unwrap(),
                "a lawyer on the matter who is not its DRI"
            );
            assert!(!may_set_rate(partner, lead, Some(matter)).await.unwrap(), "not on the matter");
        })
        .await;
    }

    #[tokio::test]
    async fn a_principal_names_others_and_the_firm_keeps_one() {
        crate::test_support::with_postgres(async {
            let ([lead, partner, _, contract, _, other], firm, _, _) = seeded().await;
            assert!(matches!(
                set_principal(partner, firm, partner, true).await,
                Err(PrincipalError::NotAllowed)
            ));
            assert!(matches!(
                set_principal(other, firm, other, true).await,
                Err(PrincipalError::NotAllowed)
            ));
            assert!(matches!(
                set_principal(lead, firm, contract, true).await,
                Err(PrincipalError::NotAMember),
            ));
            set_principal(lead, firm, partner, true).await.unwrap();
            assert_eq!(principals(firm).await.unwrap(), [lead, partner]);
            set_principal(partner, firm, lead, false).await.unwrap();
            assert!(matches!(
                set_principal(partner, firm, partner, false).await,
                Err(PrincipalError::LastPrincipal)
            ));
            assert_eq!(principals(firm).await.unwrap(), [partner]);
            assert!(principal_firm_ids(lead).await.unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn the_release_backfill_makes_every_firm_admin_a_principal() {
        crate::test_support::with_postgres(async {
            let ([lead, partner, paralegal, ..], firm, _, _) = seeded().await;
            assert_eq!(principals(firm).await.unwrap(), [lead]);
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::raw_sql(include_str!(
                "../postgres/migrations/20261206180000_admin_principals.sql"
            ))
            .execute(pg.pool())
            .await
            .unwrap();
            assert_eq!(
                principals(firm).await.unwrap(),
                [lead, partner],
                "both admins, not the clerk"
            );
            assert!(!principal_firm_ids(paralegal).await.unwrap().contains(&firm));
        })
        .await;
    }
}
