//! [Contact Preferences](../../docs/glossary/contact-preference.md) (`person_contact_preference`): how a person
//! prefers to be reached, by phone, by text or by email.

use std::collections::HashMap;

use uuid::Uuid;

use crate::postgres::PostgresDb;

/// The methods the schema admits, in the order a picker lists them.
pub const METHODS: [&str; 3] = ["phone", "text", "email"];

/// The recorded preference of each of `person_ids` that has one.
///
/// # Errors
///
/// When the read fails.
pub async fn for_people(
    pg: &PostgresDb,
    person_ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, sqlx::Error> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT person_id, method FROM person_contact_preference WHERE person_id = ANY($1)",
    )
    .bind(person_ids)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows.into_iter().collect())
}

/// Record `method` for `person_id`, or clear it with `None`. A method outside [`METHODS`] clears it too.
///
/// # Errors
///
/// When the write fails.
pub async fn set(
    pg: &PostgresDb,
    person_id: Uuid,
    method: Option<&str>,
) -> Result<(), sqlx::Error> {
    match method.filter(|m| METHODS.contains(m)) {
        Some(method) => {
            sqlx::query(
                "INSERT INTO person_contact_preference (person_id, method) VALUES ($1, $2) \
                 ON CONFLICT (person_id) DO UPDATE SET method = EXCLUDED.method, updated_at = now()",
            )
            .bind(person_id)
            .bind(method)
            .execute(pg.pool())
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM person_contact_preference WHERE person_id = $1")
                .bind(person_id)
                .execute(pg.pool())
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_preference_is_kept_per_person_and_an_unknown_method_clears_it() {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let (person, other) = (Uuid::now_v7(), Uuid::now_v7());
            for id in [person, other] {
                sqlx::query(
                    "INSERT INTO person (id,name,email) VALUES ($1,'Synthetic Contact',$2)",
                )
                .bind(id)
                .bind(format!("{id}@example.com"))
                .execute(pg.pool())
                .await
                .unwrap();
            }
            let read = || async { for_people(&pg, &[person, other]).await.unwrap() };

            assert!(read().await.is_empty());
            set(&pg, person, Some("phone")).await.unwrap();
            set(&pg, person, Some("text")).await.unwrap();
            assert_eq!(read().await, HashMap::from([(person, "text".to_owned())]));

            set(&pg, person, Some("carrier pigeon")).await.unwrap();
            assert!(read().await.is_empty());
            set(&pg, other, Some("email")).await.unwrap();
            set(&pg, other, None).await.unwrap();
            assert!(read().await.is_empty());
        })
        .await;
    }
}
