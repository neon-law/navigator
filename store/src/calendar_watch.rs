//! Google Calendar push channels for matter calendars (Waleed, 2026-12-05: a change made in Google reaches Navigator
//! at once, not at the nightly pass). Google posts to the webhook naming the channel and its token; the webhook checks
//! the token against the hash kept here and reconciles that matter.

use chrono::{DateTime, Duration, Utc};
use sha2::{Digest, Sha256};
use sqlx::Row;
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// How long before a channel expires the nightly pass replaces it.
pub const RENEW_WITHIN: Duration = Duration::days(2);

/// One push channel on one matter calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub id: Uuid,
    pub project_id: Uuid,
    pub calendar_id: String,
    pub resource_id: String,
    pub expires_at: DateTime<Utc>,
}

/// A fresh, unguessable channel token.
#[must_use]
pub fn new_token() -> String {
    let bytes: [u8; 32] = rand::random();
    hex::encode(bytes)
}

fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Whether a matter needs a new channel: none yet, one on another calendar, or one expiring soon.
#[must_use]
pub fn needs_channel(live: Option<&Channel>, calendar_id: &str, now: DateTime<Utc>) -> bool {
    live.is_none_or(|channel| {
        channel.calendar_id != calendar_id || channel.expires_at - now < RENEW_WITHIN
    })
}

/// The webhook address on a deployment's canonical host, which Google requires to be HTTPS.
#[must_use]
pub fn webhook_address(base: &str, path: &str) -> Option<String> {
    let base = base.trim().trim_end_matches('/');
    let url = if base.contains("://") {
        url::Url::parse(base).ok()?
    } else {
        url::Url::parse(&format!("https://{base}")).ok()?
    };
    (url.scheme() == "https" && url.host_str().is_some_and(|host| host != "localhost"))
        .then(|| format!("https://{}{path}", url.host_str().unwrap_or_default()))
}

fn channel(row: &sqlx::postgres::PgRow) -> Result<Channel, sqlx::Error> {
    Ok(Channel {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        calendar_id: row.try_get("calendar_id")?,
        resource_id: row.try_get("resource_id")?,
        expires_at: row.try_get("expires_at")?,
    })
}

/// Every channel on a matter, newest first.
///
/// # Errors
/// The read fails.
pub async fn for_project(pg: &PostgresDb, project_id: Uuid) -> Result<Vec<Channel>, sqlx::Error> {
    sqlx::query(
        "SELECT id,project_id,calendar_id,resource_id,expires_at FROM calendar_watch_channels \
         WHERE project_id=$1 ORDER BY expires_at DESC, inserted_at DESC",
    )
    .bind(project_id)
    .fetch_all(&pg.0)
    .await?
    .iter()
    .map(channel)
    .collect()
}

/// Keep a channel Google opened, with only its token's hash.
///
/// # Errors
/// The write fails.
pub async fn record(pg: &PostgresDb, channel: &Channel, token: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO calendar_watch_channels (id,project_id,calendar_id,resource_id,token_sha256,expires_at) \
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(channel.id)
    .bind(channel.project_id)
    .bind(&channel.calendar_id)
    .bind(&channel.resource_id)
    .bind(token_hash(token))
    .bind(channel.expires_at)
    .execute(&pg.0)
    .await?;
    Ok(())
}

/// Forget a channel once it is stopped or has expired.
///
/// # Errors
/// The write fails.
pub async fn forget(pg: &PostgresDb, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM calendar_watch_channels WHERE id=$1")
        .bind(id)
        .execute(&pg.0)
        .await?;
    Ok(())
}

/// The live channel a notification names, if its token matches. An unknown, expired or mismatched channel is `None`.
///
/// # Errors
/// The read fails.
pub async fn verify(
    pg: &PostgresDb,
    id: Uuid,
    token: &str,
    now: DateTime<Utc>,
) -> Result<Option<Channel>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT id,project_id,calendar_id,resource_id,expires_at,token_sha256 FROM calendar_watch_channels \
         WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(&pg.0)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let stored: String = row.try_get("token_sha256")?;
    let offered = token_hash(token);
    // Equal-length hex digests, compared without an early exit.
    let same = stored.len() == offered.len()
        && stored
            .bytes()
            .zip(offered.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0;
    let found = channel(&row)?;
    Ok((same && found.expires_at > now).then_some(found))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_is_renewed_two_days_before_it_expires_or_when_the_calendar_changes() {
        let now = Utc::now();
        let live = Channel {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            calendar_id: "c_1".into(),
            resource_id: "r".into(),
            expires_at: now + Duration::days(5),
        };
        assert!(needs_channel(None, "c_1", now));
        assert!(!needs_channel(Some(&live), "c_1", now));
        assert!(needs_channel(Some(&live), "c_2", now));
        assert!(needs_channel(Some(&live), "c_1", now + Duration::days(4)));
    }

    #[test]
    fn the_webhook_address_is_https_on_the_canonical_host() {
        let path = "/webhook/google-calendar";
        assert_eq!(
            webhook_address("navigator.example.com", path).as_deref(),
            Some("https://navigator.example.com/webhook/google-calendar")
        );
        assert_eq!(
            webhook_address("https://navigator.example.com/", path).as_deref(),
            Some("https://navigator.example.com/webhook/google-calendar")
        );
        assert_eq!(webhook_address("http://navigator.example.com", path), None);
        assert_eq!(webhook_address("localhost", path), None);
    }

    #[tokio::test]
    async fn a_notification_is_trusted_only_with_its_channels_token() {
        crate::test_support::with_postgres(async {
            let (project_id, _) = crate::test_support::seed_calendar_project().await;
            let pg = PostgresDb::application().await.unwrap();
            let now = DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
            let token = new_token();
            let live = Channel {
                id: Uuid::now_v7(),
                project_id,
                calendar_id: "c_1".into(),
                resource_id: "r_1".into(),
                expires_at: now + Duration::days(7),
            };
            record(&pg, &live, &token).await.unwrap();
            assert_eq!(
                verify(&pg, live.id, &token, now).await.unwrap(),
                Some(live.clone())
            );
            assert_eq!(verify(&pg, live.id, "guess", now).await.unwrap(), None);
            assert_eq!(
                verify(&pg, Uuid::now_v7(), &token, now).await.unwrap(),
                None
            );
            assert_eq!(
                verify(&pg, live.id, &token, now + Duration::days(8))
                    .await
                    .unwrap(),
                None
            );
            assert_eq!(
                for_project(&pg, project_id).await.unwrap(),
                vec![live.clone()]
            );
            forget(&pg, live.id).await.unwrap();
            assert!(for_project(&pg, project_id).await.unwrap().is_empty());
        })
        .await;
    }
}
