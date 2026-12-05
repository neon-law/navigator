//! One Stripe Customer per billed Person in each of the Firm's Stripe
//! accounts (ENG-1342, LAW-571): saved the moment Stripe returns it, so the
//! next draft on the same account reuses it instead of creating another.
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// The saved Customer for `person` on `account`.
///
/// # Errors
/// A database failure.
pub async fn find(
    pg: &PostgresDb,
    firm_id: Uuid,
    account: &str,
    person: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT customer_id FROM stripe_customer WHERE firm_id=$1 AND stripe_account_id=$2 AND person_id=$3",
    )
    .bind(firm_id)
    .bind(account)
    .bind(person)
    .fetch_optional(&pg.0)
    .await
}

/// The Person identity and its current Customer on exactly one account.
/// The row lock makes Person edits, first billing, and sync read the source
/// identity in order. Dropping the operation releases the lock.
pub struct CustomerIdentity {
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    firm: Uuid,
    account: String,
    pub person: Uuid,
    pub name: String,
    pub email: String,
    pub customer: Option<String>,
}

impl CustomerIdentity {
    /// Save the verified mapping before releasing the identity lock.
    pub async fn save(mut self, customer: &str) -> Result<(), sqlx::Error> {
        let written = sqlx::query(
            "INSERT INTO stripe_customer (firm_id,stripe_account_id,person_id,customer_id)
             VALUES ($1,$2,$3,$4)
             ON CONFLICT (stripe_account_id,person_id)
             DO UPDATE SET customer_id=excluded.customer_id, updated_at=now()
             WHERE stripe_customer.firm_id=excluded.firm_id",
        )
        .bind(self.firm)
        .bind(&self.account)
        .bind(self.person)
        .bind(customer)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        if written != 1 {
            return Err(sqlx::Error::RowNotFound);
        }
        self.tx.commit().await
    }
}

pub async fn lock_identity(
    pg: &PostgresDb,
    firm: Uuid,
    account: &str,
    person: Uuid,
) -> Result<CustomerIdentity, sqlx::Error> {
    let mut tx = pg.0.begin().await?;
    let (name, email) = sqlx::query_as("SELECT name,email FROM person WHERE id=$1 FOR UPDATE")
        .bind(person)
        .fetch_one(&mut *tx)
        .await?;
    let customer = sqlx::query_scalar(
        "SELECT customer_id FROM stripe_customer WHERE firm_id=$1 AND stripe_account_id=$2 AND person_id=$3",
    ).bind(firm).bind(account).bind(person).fetch_optional(&mut *tx).await?;
    Ok(CustomerIdentity {
        tx,
        firm,
        account: account.to_owned(),
        person,
        name,
        email,
        customer,
    })
}

/// Where a Person already has Customers. A Person edit never expands this scope.
pub async fn linked_accounts(
    pg: &PostgresDb,
    person: Uuid,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT firm_id,stripe_account_id FROM stripe_customer WHERE person_id=$1 ORDER BY firm_id,stripe_account_id",
    ).bind(person).fetch_all(&pg.0).await
}

pub struct LinkedCustomer {
    pub person: Uuid,
    pub customer: String,
    pub name: String,
    pub email: String,
}

pub async fn firm_account_customers(
    pg: &PostgresDb,
    firm: Uuid,
    account: &str,
) -> Result<Vec<LinkedCustomer>, sqlx::Error> {
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT p.id,s.customer_id,p.name,p.email FROM stripe_customer s
         JOIN person p ON p.id=s.person_id WHERE s.firm_id=$1 AND s.stripe_account_id=$2 ORDER BY p.id",
    ).bind(firm).bind(account).fetch_all(&pg.0).await?;
    Ok(rows
        .into_iter()
        .map(|(person, customer, name, email)| LinkedCustomer {
            person,
            customer,
            name,
            email,
        })
        .collect())
}

pub async fn firm_accounts(pg: &PostgresDb, firm: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT stripe_account_id FROM stripe_customer WHERE firm_id=$1 ORDER BY stripe_account_id",
    ).bind(firm).fetch_all(&pg.0).await
}
