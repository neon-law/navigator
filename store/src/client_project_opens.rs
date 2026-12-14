//! A client's opens of a Project's matter page.
//!
//! The portal records an open when a client session reads the Project detail page. The table's unique key keeps at
//! most one row per client, Project and UTC day, so a reload or a second tab records nothing new. A DBOS sweep posts
//! one mechanism-only notice per row to the Project's private Slack channel.

use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// One recorded open: identifiers and times only.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClientProjectOpen {
    pub id: Uuid,
    pub project_id: Uuid,
    pub person_id: Uuid,
    pub opened_at: DateTime<Utc>,
    /// The client had never opened this Project before.
    pub first_open: bool,
}

macro_rules! columns {
    () => {
        "id, project_id, person_id, opened_at, first_open"
    };
}

fn row(row: &sqlx::postgres::PgRow) -> Result<ClientProjectOpen, sqlx::Error> {
    Ok(ClientProjectOpen {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        person_id: row.try_get("person_id")?,
        opened_at: row.try_get("opened_at")?,
        first_open: row.try_get("first_open")?,
    })
}

/// Record that the client opened the Project at `at`. `None` when the client already opened it that UTC day.
///
/// # Errors
/// PostgreSQL is unavailable or refuses the write.
pub async fn record(
    pg: &PostgresDb,
    project_id: Uuid,
    person_id: Uuid,
    at: DateTime<Utc>,
) -> Result<Option<ClientProjectOpen>, sqlx::Error> {
    sqlx::query(concat!(
        "INSERT INTO client_project_open (project_id, person_id, opened_at, opened_on, first_open) \
         SELECT $1, $2, $3, ($3 AT TIME ZONE 'UTC')::date, NOT EXISTS (\
             SELECT 1 FROM client_project_open WHERE project_id = $1 AND person_id = $2) \
         ON CONFLICT (project_id, person_id, opened_on) DO NOTHING RETURNING ",
        columns!()
    ))
    .bind(project_id)
    .bind(person_id)
    .bind(at)
    .fetch_optional(pg.pool())
    .await?
    .as_ref()
    .map(row)
    .transpose()
}

/// Every open recorded at or after `since`, oldest first.
///
/// # Errors
/// PostgreSQL is unavailable or refuses the read.
pub async fn since(
    pg: &PostgresDb,
    since: DateTime<Utc>,
) -> Result<Vec<ClientProjectOpen>, sqlx::Error> {
    sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM client_project_open WHERE opened_at >= $1 ORDER BY opened_at, id"
    ))
    .bind(since)
    .fetch_all(pg.pool())
    .await?
    .iter()
    .map(row)
    .collect()
}

/// One open by its id.
///
/// # Errors
/// PostgreSQL is unavailable or refuses the read.
pub async fn find(pg: &PostgresDb, id: Uuid) -> Result<Option<ClientProjectOpen>, sqlx::Error> {
    sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM client_project_open WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pg.pool())
    .await?
    .as_ref()
    .map(row)
    .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application_store::ApplicationStore;
    use crate::persons::{self, NewPerson};
    use crate::test_support::{seed_project_on_firm, with_postgres};
    use chrono::TimeZone;

    #[tokio::test]
    async fn one_open_per_client_project_and_utc_day_and_only_the_first_is_first() {
        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = PostgresDb::application().await.unwrap();
            let project = seed_project_on_firm(&db, None, "Client open fixture").await;
            let other = seed_project_on_firm(&db, None, "Client open other fixture").await;
            let client = persons::create(
                &db,
                &NewPerson::new(
                    "Synthetic Client",
                    format!("client-open-{}@example.test", Uuid::now_v7().simple()),
                ),
            )
            .await
            .unwrap();
            let morning = Utc.with_ymd_and_hms(2026, 12, 14, 0, 30, 0).unwrap();
            let evening = Utc.with_ymd_and_hms(2026, 12, 14, 23, 59, 0).unwrap();
            let next_day = Utc.with_ymd_and_hms(2026, 12, 15, 0, 0, 1).unwrap();

            let first = record(&pg, project.id, client.id, morning)
                .await
                .unwrap()
                .expect("the day's first open is recorded");
            assert!(first.first_open);
            assert_eq!(
                record(&pg, project.id, client.id, evening).await.unwrap(),
                None,
                "a second open the same UTC day records nothing"
            );
            let later = record(&pg, project.id, client.id, next_day)
                .await
                .unwrap()
                .expect("the next UTC day records again");
            assert!(!later.first_open);
            let elsewhere = record(&pg, other.id, client.id, evening)
                .await
                .unwrap()
                .expect("another Project keeps its own key");
            assert!(elsewhere.first_open);

            let duplicate = sqlx::query(
                "INSERT INTO client_project_open (project_id, person_id, opened_at, opened_on, first_open) \
                 VALUES ($1, $2, $3, '2026-12-14', false)",
            )
            .bind(project.id)
            .bind(client.id)
            .bind(evening)
            .execute(pg.pool())
            .await;
            assert!(duplicate.is_err(), "the database refuses a second row for the day");

            let opens = since(&pg, morning).await.unwrap();
            let mine: Vec<_> = opens
                .iter()
                .filter(|open| open.person_id == client.id)
                .map(|open| open.id)
                .collect();
            assert_eq!(mine, vec![first.id, elsewhere.id, later.id]);
            assert_eq!(find(&pg, first.id).await.unwrap(), Some(first));
        })
        .await;
    }
}
