//! Firm-paid Assistant Chat usage for one Person's Pacific calendar day.

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::America::Los_Angeles;
use uuid::Uuid;

use crate::postgres::PostgresDb;

pub const DAILY_MICROS: i64 = 20_000_000;

pub struct Reservation {
    id: Uuid,
    max_micros: i64,
}

const USED: &str = "SELECT COALESCE(SUM(COALESCE(settled_micros, reserved_micros)),0)::bigint
    FROM daily_chat_allowance WHERE person_id=$1 AND allowance_day=$2";

fn day(at: DateTime<Utc>) -> NaiveDate {
    at.with_timezone(&Los_Angeles).date_naive()
}

/// The unspent and unreserved part of the Person's allowance.
pub async fn remaining(
    pg: &PostgresDb,
    person: Uuid,
    at: DateTime<Utc>,
) -> Result<i64, sqlx::Error> {
    let used: i64 = sqlx::query_scalar(USED)
        .bind(person)
        .bind(day(at))
        .fetch_one(pg.pool())
        .await?;
    Ok(DAILY_MICROS - used)
}

/// Serialize holds per Person and Pacific day, across the Firms paying for them.
pub async fn reserve(
    pg: &PostgresDb,
    person: Uuid,
    firm: Uuid,
    micros: i64,
    at: DateTime<Utc>,
) -> Result<Option<Reservation>, sqlx::Error> {
    if !(1..=DAILY_MICROS).contains(&micros) {
        return Ok(None);
    }
    let day = day(at);
    let mut tx = pg.pool().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("daily_chat_allowance:{person}:{day}"))
        .execute(&mut *tx)
        .await?;
    let used: i64 = sqlx::query_scalar(USED)
        .bind(person)
        .bind(day)
        .fetch_one(&mut *tx)
        .await?;
    if micros > DAILY_MICROS - used {
        return Ok(None);
    }
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO daily_chat_allowance
        (id, person_id, firm_id, allowance_day, reserved_micros, reserved_at)
        VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(id)
    .bind(person)
    .bind(firm)
    .bind(day)
    .bind(micros)
    .bind(at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(Reservation {
        id,
        max_micros: micros,
    }))
}

/// Record the final cost. A provider failure settles at zero and releases the hold.
pub async fn settle(
    pg: &PostgresDb,
    reservation: &Reservation,
    micros: i64,
) -> Result<(), sqlx::Error> {
    if !(0..=reservation.max_micros).contains(&micros) {
        return Err(sqlx::Error::Protocol(
            "Daily Chat Allowance settlement exceeds its reservation".into(),
        ));
    }
    let changed = sqlx::query(
        "UPDATE daily_chat_allowance SET settled_micros=$2
         WHERE id=$1 AND (settled_micros IS NULL OR settled_micros=$2)",
    )
    .bind(reservation.id)
    .bind(micros)
    .execute(pg.pool())
    .await?;
    if changed.rows_affected() == 0 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persons::{NewPerson, Role};
    use crate::test_support::{seed_firm_with_new_brand, with_native_application_fixture};

    #[tokio::test]
    async fn the_allowance_is_shared_across_firms_by_one_person_and_resets_at_pacific_midnight() {
        with_native_application_fixture(|db, pg| async move {
            let (first_firm, _) = seed_firm_with_new_brand(&db, "synthetic-allowance-a").await;
            let (second_firm, _) = seed_firm_with_new_brand(&db, "synthetic-allowance-b").await;
            let mut lawyers = Vec::new();
            for label in ["first", "second"] {
                let person = crate::persons::create(
                    &db,
                    &NewPerson::with_role(
                        "Synthetic lawyer",
                        format!("allowance-{label}@example.test"),
                        Role::Lawyer,
                    ),
                )
                .await
                .unwrap();
                lawyers.push(person.id);
            }
            let before = "2026-12-10T07:59:59Z".parse().unwrap();
            let midnight = "2026-12-10T08:00:00Z".parse().unwrap();
            let used = reserve(&pg, lawyers[0], first_firm, 19_990_000, before)
                .await
                .unwrap()
                .unwrap();
            settle(&pg, &used, 19_990_000).await.unwrap();
            assert_eq!(remaining(&pg, lawyers[0], before).await.unwrap(), 10_000);
            assert!(reserve(&pg, lawyers[0], second_firm, 10_001, before)
                .await
                .unwrap()
                .is_none());
            assert_eq!(
                remaining(&pg, lawyers[1], before).await.unwrap(),
                20_000_000
            );
            assert_eq!(
                remaining(&pg, lawyers[0], midnight).await.unwrap(),
                20_000_000
            );
        })
        .await;
    }
}
