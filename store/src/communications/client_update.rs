//! Freshness of human-authored outbound Communications to a matter's client.

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use super::{authority, CommunicationError, CommunicationsAuthorityError};

const WINDOW_DAYS: i64 = 7;

#[derive(Debug, Serialize)]
pub struct Freshness {
    pub last_client_update_at: Option<DateTime<Utc>>,
    pub days_since: Option<i64>,
    pub window_days: i64,
    pub stale: bool,
}

fn measure(opened: DateTime<Utc>, last: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Freshness {
    let age = |date: DateTime<Utc>| (now.date_naive() - date.date_naive()).num_days().max(0);
    Freshness {
        last_client_update_at: last,
        days_since: last.map(age),
        window_days: WINDOW_DAYS,
        stale: age(last.unwrap_or(opened)) > WINDOW_DAYS,
    }
}

/// Read a Project's last qualifying update. The caller must authorize the
/// Project for the current viewer before reading this report.
///
/// # Errors
///
/// Propagates PostgreSQL errors.
pub async fn read(
    project: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<Freshness>, CommunicationError> {
    let pg = authority::authority().await?;
    let result = sqlx::query_as::<_, (DateTime<Utc>, Option<DateTime<Utc>>)>(
        "SELECT project.inserted_at, (
            SELECT max(c.occurred_at)
            FROM communication c
            WHERE c.project_id=project.id AND c.direction='outbound'
                AND c.author_person_id IS NOT NULL AND c.retired_at IS NULL AND c.occurred_at<=$2
                AND c.channel IN ('email_outbound','portal_message','call')
                AND (c.counterparty_role IS NULL OR c.counterparty_role='client')
                AND EXISTS (
                    SELECT FROM person_project_role r JOIN person p ON p.id=r.person_id
                    WHERE r.project_id=project.id AND (r.participation='client' OR r.is_client_dri)
                      AND r.person_id<>c.author_person_id
                      AND (
                        lower(btrim(c.counterparty))=p.email_lower
                        OR c.counterparty=p.phone
                        OR EXISTS (
                            SELECT FROM person_mailbox alias
                            WHERE alias.person_id=p.id AND alias.id=lower(btrim(c.counterparty))
                        )
                      )
                )
         ) FROM project WHERE project.id=$1 AND project.status IN ('open','pitch')",
    )
    .bind(project)
    .bind(now)
    .fetch_optional(&pg.0)
    .await
    .map_err(CommunicationsAuthorityError::from)?;
    Ok(result.map(|(opened, last)| measure(opened, last, now)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Days;

    #[test]
    fn age_threshold_follows_the_last_qualifying_update_or_opening_date() {
        let now = "2026-12-06T10:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let eight_ago = now.checked_sub_days(Days::new(8)).unwrap();
        let stale = measure(eight_ago, Some(eight_ago), now);
        assert_eq!(stale.days_since, Some(8));
        assert!(stale.stale);
        assert!(measure(eight_ago, None, now).stale);
        assert!(!measure(eight_ago, Some(now), now).stale);
        assert!(!measure(now, None, now).stale);
    }
}
