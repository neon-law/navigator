//! The Firm's mail provider is independent of its shared Calendar.

use model::mail_provider::MailProvider;
use uuid::Uuid;

use super::{authorize_manage_firm, FirmError};
use crate::{application_store::ApplicationStore, persons::Role};

pub async fn mail_provider(firm_id: Uuid) -> Result<MailProvider, FirmError> {
    let pg = crate::postgres::tenancy::db().await?;
    let (kind, tenant, client): (String, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT mail_provider, outlook_tenant_id, outlook_client_id FROM firm WHERE id=$1",
    )
    .bind(firm_id)
    .fetch_optional(pg.pool())
    .await?
    .ok_or(FirmError::NoSuchFirm(firm_id))?;
    match (kind.as_str(), tenant, client) {
        ("gmail", None, None) => Ok(MailProvider::Gmail),
        ("outlook", Some(tenant_id), Some(client_id)) => Ok(MailProvider::Outlook {
            tenant_id,
            client_id,
        }),
        _ => Err(FirmError::InvalidMailProvider),
    }
}

pub async fn set_mail_provider(
    application_store: &ApplicationStore,
    role: Role,
    actor: Option<Uuid>,
    firm: Uuid,
    settings: MailProvider,
) -> Result<(), FirmError> {
    authorize_manage_firm(application_store, role, actor, firm).await?;
    let (kind, tenant, client) = match settings {
        MailProvider::Gmail => ("gmail", None, None),
        MailProvider::Outlook {
            tenant_id,
            client_id,
        } if !tenant_id.is_nil() && !client_id.is_nil() => {
            ("outlook", Some(tenant_id), Some(client_id))
        }
        MailProvider::Outlook { .. } => return Err(FirmError::InvalidMailProvider),
    };
    let pg = crate::postgres::tenancy::db().await?;
    let result = sqlx::query(
        "UPDATE firm SET mail_provider=$2, outlook_tenant_id=$3, outlook_client_id=$4, updated_at=now() WHERE id=$1",
    )
    .bind(firm)
    .bind(kind)
    .bind(tenant)
    .bind(client)
    .execute(pg.pool())
    .await?;
    if result.rows_affected() == 0 {
        return Err(FirmError::NoSuchFirm(firm));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn firm_mail_defaults_to_gmail_and_outlook_requires_the_firm_own_admin() {
        crate::test_support::with_required_postgres(async {
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let firm: Uuid = sqlx::query_scalar(
                "INSERT INTO firm (name, slug, status) VALUES ('Example Firm','example-mail','active') RETURNING id",
            )
            .fetch_one(pg.pool()).await.unwrap();
            let other: Uuid = sqlx::query_scalar(
                "INSERT INTO firm (name, slug, status) VALUES ('Other Firm','other-mail','active') RETURNING id",
            )
            .fetch_one(pg.pool()).await.unwrap();
            let lawyer: Uuid = sqlx::query_scalar(
                "INSERT INTO person (email, name, role) VALUES ('lawyer@example.test','Example Lawyer','lawyer') RETURNING id",
            )
            .fetch_one(pg.pool()).await.unwrap();
            sqlx::query("INSERT INTO person_firm_role (person_id, firm_id, membership) VALUES ($1, $2, 'lawyer')")
                .bind(lawyer).bind(firm).execute(pg.pool()).await.unwrap();
            let app = ApplicationStore::uninitialized();
            let outlook = MailProvider::Outlook {
                tenant_id: Uuid::new_v4(),
                client_id: Uuid::new_v4(),
            };
            assert_eq!(mail_provider(firm).await.unwrap(), MailProvider::Gmail);
            assert!(sqlx::query("UPDATE firm SET mail_provider='outlook' WHERE id=$1")
                .bind(firm).execute(pg.pool()).await.is_err());
            assert!(matches!(set_mail_provider(&app, Role::Lawyer, Some(lawyer), firm, outlook).await,
                Err(FirmError::NotAuthorized)));
            assert!(matches!(set_mail_provider(&app, Role::Admin, Some(lawyer), other, outlook).await,
                Err(FirmError::NotAuthorized)));
            set_mail_provider(&app, Role::Owner, None, firm, outlook).await.unwrap();
            assert_eq!(mail_provider(firm).await.unwrap(), outlook);
            assert_eq!(mail_provider(other).await.unwrap(), MailProvider::Gmail);
            let missing = set_mail_provider(&app, Role::Owner, None, Uuid::new_v4(), outlook).await;
            assert!(matches!(missing, Err(FirmError::NoSuchFirm(_))));
            // The Firm is gone by the time its setting is written.
            sqlx::raw_sql(
                "CREATE FUNCTION swallow_row() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RETURN NULL; END $$; CREATE TRIGGER a_swallow_row BEFORE UPDATE \
                 ON firm FOR EACH ROW EXECUTE FUNCTION swallow_row()",
            )
            .execute(pg.pool()).await.unwrap();
            let gone = set_mail_provider(&app, Role::Owner, None, other, outlook).await;
            assert!(matches!(gone, Err(FirmError::NoSuchFirm(id)) if id == other));
        }).await;
    }
}
