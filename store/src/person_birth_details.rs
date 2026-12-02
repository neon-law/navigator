//! The birth details a Person explicitly saves to their own chart profile.

use chrono::{NaiveDate, NaiveTime};
use uuid::Uuid;

use crate::postgres::PostgresDb;

pub struct BirthDetails {
    pub birth_date: NaiveDate,
    pub birth_time: NaiveTime,
    pub city: String,
    pub country: String,
}

/// Read the supplied session Person's saved details.
pub async fn read(db: &PostgresDb, person_id: Uuid) -> Result<Option<BirthDetails>, sqlx::Error> {
    let birth = sqlx::query_as::<_, (NaiveDate, NaiveTime, String, String)>(
        "SELECT birth_date, birth_time, city, country FROM person_birth_details WHERE person_id = $1",
    )
    .bind(person_id)
    .fetch_optional(db.pool())
    .await?;
    Ok(
        birth.map(|(birth_date, birth_time, city, country)| BirthDetails {
            birth_date,
            birth_time,
            city,
            country,
        }),
    )
}

/// Replace the supplied session Person's details in one statement.
pub async fn save(
    db: &PostgresDb,
    person_id: Uuid,
    birth: &BirthDetails,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO person_birth_details (person_id, birth_date, birth_time, city, country)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (person_id) DO UPDATE SET birth_date = EXCLUDED.birth_date,
         birth_time = EXCLUDED.birth_time, city = EXCLUDED.city, country = EXCLUDED.country",
    )
    .bind(person_id)
    .bind(birth.birth_date)
    .bind(birth.birth_time)
    .bind(&birth.city)
    .bind(&birth.country)
    .execute(db.pool())
    .await?;
    Ok(())
}

/// Clear the supplied session Person's saved details, including on a retry.
pub async fn remove(db: &PostgresDb, person_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM person_birth_details WHERE person_id = $1")
        .bind(person_id)
        .execute(db.pool())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persons::{self, NewPerson};

    #[tokio::test]
    async fn birth_details_are_replaced_and_removed_for_one_person() {
        crate::test_support::with_native_application_fixture(|app, db| async move {
            let first = persons::create(&app, &NewPerson::new("First", "birth-first@example.test"))
                .await
                .unwrap()
                .id;
            let second =
                persons::create(&app, &NewPerson::new("Second", "birth-second@example.test"))
                    .await
                    .unwrap()
                    .id;
            assert!(read(&db, first).await.unwrap().is_none());

            let mut birth = BirthDetails {
                birth_date: "1990-06-15".parse().unwrap(),
                birth_time: "10:30".parse().unwrap(),
                city: "New York City".into(),
                country: "US".into(),
            };
            save(&db, first, &birth).await.unwrap();
            birth.city = "Chicago".into();
            save(&db, second, &birth).await.unwrap();
            assert_eq!(
                read(&db, first).await.unwrap().unwrap().city,
                "New York City"
            );

            birth.city = "Boston".into();
            save(&db, first, &birth).await.unwrap();
            assert_eq!(read(&db, first).await.unwrap().unwrap().city, "Boston");

            remove(&db, first).await.unwrap();
            remove(&db, first).await.unwrap();
            assert!(read(&db, first).await.unwrap().is_none());
            assert_eq!(read(&db, second).await.unwrap().unwrap().city, "Chicago");
        })
        .await;
    }
}
