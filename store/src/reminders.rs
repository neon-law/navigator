//! Reminders on deadlines and tasks (Waleed, 2026-12-05): set when the item is created or in its drawer, several at
//! once, from the quick picks or a custom time, and written to the item's Google Calendar event. A deadline the lawyer
//! has not set takes its kind's default ([`crate::deadline_calendar::ItemKind::default_reminders`]); a task has none
//! until one is chosen.
use std::collections::HashMap;

use uuid::Uuid;

pub use model::reminders::{
    choices, clean, from_amount, label, recorded, text, MAX_COUNT, MAX_MINUTES, QUICK_PICKS,
};

/// The private property on a mirrored Google event naming the reminders Navigator last wrote to it, so a change a
/// lawyer makes in Google Calendar can be told apart and adopted (Waleed, 2026-12-05).
pub const EVENT_KEY: &str = "navigator_reminders";

/// The reminders a lawyer set on the event in Google Calendar, when they differ from what Navigator last wrote and the
/// event is otherwise as Navigator left it. Google's choice then becomes the item's own.
#[must_use]
pub fn changed_in_google(stored: &cloud::calendar::StoredEvent) -> Option<Vec<i64>> {
    let written = stored.private_properties.get(EVENT_KEY)?;
    let google = stored.reminders.as_ref()?;
    (stored.can_write() && recorded(google) != *written).then(|| google.clone())
}

async fn deadlines_pg(
) -> Result<crate::postgres::PostgresDb, crate::postgres::matter::MatterAuthorityError> {
    crate::postgres::matter::authority_for("project_deadlines").await
}

/// The reminders a lawyer chose for one deadline; `None` when it takes its kind's default.
///
/// # Errors
/// The database refused the read.
pub async fn for_deadline(
    deadline_id: Uuid,
) -> Result<Option<Vec<i64>>, crate::postgres::matter::MatterAuthorityError> {
    let pg = deadlines_pg().await?;
    sqlx::query_scalar("SELECT minutes FROM project_deadline_reminders WHERE deadline_id=$1")
        .bind(deadline_id)
        .fetch_optional(pg.pool())
        .await
        .map_err(Into::into)
}

/// Every chosen deadline reminder on one matter, by deadline.
///
/// # Errors
/// The database refused the read.
pub async fn for_project_deadlines(
    project_id: Uuid,
) -> Result<HashMap<Uuid, Vec<i64>>, crate::postgres::matter::MatterAuthorityError> {
    let pg = deadlines_pg().await?;
    let rows: Vec<(Uuid, Vec<i64>)> = sqlx::query_as(
        "SELECT r.deadline_id, r.minutes FROM project_deadline_reminders r \
         JOIN project_deadlines d ON d.id = r.deadline_id WHERE d.project_id=$1",
    )
    .bind(project_id)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows.into_iter().collect())
}

/// Choose one deadline's reminders; `None` returns it to its kind's default. An empty list means no reminder.
///
/// # Errors
/// An invalid list, or the database refused the write.
pub async fn set_for_deadline(
    deadline_id: Uuid,
    minutes: Option<&[i64]>,
    actor: Option<Uuid>,
) -> Result<(), crate::project_deadlines::DeadlineError> {
    let pg = deadlines_pg().await?;
    match minutes {
        None => {
            sqlx::query("DELETE FROM project_deadline_reminders WHERE deadline_id=$1")
                .bind(deadline_id)
                .execute(pg.pool())
                .await
                .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
        }
        Some(minutes) => {
            let list = clean(minutes).map_err(|reason| {
                crate::project_deadlines::DeadlineError::Invalid(reason.into())
            })?;
            sqlx::query(
                "INSERT INTO project_deadline_reminders (deadline_id, minutes, actor_person_id) VALUES ($1, $2, $3) \
                 ON CONFLICT (deadline_id) DO UPDATE SET minutes=EXCLUDED.minutes, \
                 actor_person_id=EXCLUDED.actor_person_id, updated_at=clock_timestamp()",
            )
            .bind(deadline_id)
            .bind(&list)
            .bind(actor)
            .execute(pg.pool())
            .await
            .map_err(crate::postgres::matter::MatterAuthorityError::from)?;
        }
    }
    Ok(())
}

/// The reminders chosen for one task; empty when none.
///
/// # Errors
/// The database refused the read.
pub async fn for_task(
    pg: &crate::postgres::PostgresDb,
    task_id: Uuid,
) -> Result<Vec<i64>, sqlx::Error> {
    Ok(
        sqlx::query_scalar("SELECT minutes FROM project_task_reminders WHERE task_id=$1")
            .bind(task_id)
            .fetch_optional(pg.pool())
            .await?
            .unwrap_or_default(),
    )
}

/// Every task reminder on one matter, by task.
///
/// # Errors
/// The database refused the read.
pub async fn for_project_tasks(
    pg: &crate::postgres::PostgresDb,
    project_id: Uuid,
) -> Result<HashMap<Uuid, Vec<i64>>, sqlx::Error> {
    let rows: Vec<(Uuid, Vec<i64>)> = sqlx::query_as(
        "SELECT r.task_id, r.minutes FROM project_task_reminders r \
         JOIN project_task t ON t.id = r.task_id WHERE t.project_id=$1",
    )
    .bind(project_id)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows.into_iter().collect())
}

/// Choose one task's reminders; an empty list removes them.
///
/// # Errors
/// An invalid list (as a message), or the database refused the write.
pub async fn set_for_task(
    pg: &crate::postgres::PostgresDb,
    task_id: Uuid,
    minutes: &[i64],
    actor: Option<Uuid>,
) -> Result<(), String> {
    let list = clean(minutes).map_err(str::to_string)?;
    let result = if list.is_empty() {
        sqlx::query("DELETE FROM project_task_reminders WHERE task_id=$1")
            .bind(task_id)
            .execute(pg.pool())
            .await
    } else {
        sqlx::query(
            "INSERT INTO project_task_reminders (task_id, minutes, actor_person_id) VALUES ($1, $2, $3) \
             ON CONFLICT (task_id) DO UPDATE SET minutes=EXCLUDED.minutes, \
             actor_person_id=EXCLUDED.actor_person_id, updated_at=clock_timestamp()",
        )
        .bind(task_id)
        .bind(&list)
        .bind(actor)
        .execute(pg.pool())
        .await
    };
    result.map(|_| ()).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_kept_longest_first_without_duplicates_and_within_reach() {
        assert_eq!(
            clean(&[300, 10_080, 1_440, 300]).unwrap(),
            vec![10_080, 1_440, 300]
        );
        assert!(clean(&[MAX_MINUTES + 1]).is_err());
        assert!(clean(&[-5]).is_err());
        assert!(clean(&[1, 2, 3, 4, 5, 6]).is_err());
        assert_eq!(clean(&[]).unwrap(), Vec::<i64>::new());
    }

    #[test]
    fn each_reminder_reads_in_its_largest_whole_unit() {
        assert_eq!(label(10_080), "1 week");
        assert_eq!(label(5_760), "4 days");
        assert_eq!(label(1_440), "1 day");
        assert_eq!(label(300), "5 hours");
        assert_eq!(label(30), "30 minutes");
        assert_eq!(label(0), "At the time");
        assert_eq!(from_amount(2, "hours"), Some(120));
        assert_eq!(from_amount(2, "fortnights"), None);
    }
}
