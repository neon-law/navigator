//! Google Calendar push notifications for matter calendars (Waleed, 2026-12-05: a date, title or reminder changed in
//! Google reaches Navigator at once). The mirror opens one channel per matter calendar and renews it before it expires;
//! Google posts here naming the channel and its token, and the matter is reconciled a few seconds later. The post
//! carries no event data, so a forged one could at most cause a reconcile, and an unknown or mismatched token gets
//! nothing.

use std::{
    collections::HashSet,
    sync::{Arc, LazyLock, Mutex},
};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
};
use chrono::Utc;
use store::{calendar_watch, postgres::PostgresDb};
use uuid::Uuid;
use workflows::dbos_engine::deadline_mirror::MirrorSource;

use crate::AppState;

/// Where Google posts a matter calendar's change notifications.
pub(crate) const PATH: &str = "/webhook/google-calendar";

/// How long a notification waits, so a burst of changes is reconciled once.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(3);

static PENDING: LazyLock<Mutex<HashSet<Uuid>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// `POST /webhook/google-calendar`: Google's notice that a matter calendar changed.
pub(crate) async fn webhook(State(state): State<AppState>, headers: HeaderMap) -> StatusCode {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let (Some(id), Some(token)) = (
        header("x-goog-channel-id").and_then(|value| value.parse::<Uuid>().ok()),
        header("x-goog-channel-token"),
    ) else {
        return StatusCode::NOT_FOUND;
    };
    let Ok(pg) = PostgresDb::from_env().await else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    let channel = match calendar_watch::verify(&pg, id, token, Utc::now()).await {
        Ok(Some(channel)) => channel,
        Ok(None) => return StatusCode::NOT_FOUND,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE,
    };
    // Google's first post only confirms the channel.
    if header("x-goog-resource-state") != Some("sync") {
        schedule(&state, channel.project_id);
    }
    StatusCode::OK
}

/// Reconcile a matter shortly, once however many notifications arrive meanwhile.
fn schedule(state: &AppState, project_id: Uuid) {
    if !PENDING
        .lock()
        .is_ok_and(|mut pending| pending.insert(project_id))
    {
        return;
    }
    tokio::spawn(settle(mirror(state), project_id));
}

fn mirror(state: &AppState) -> crate::calendar_mirror::ScheduledMirror {
    crate::calendar_mirror::ScheduledMirror {
        application_store: state.application_store.clone(),
        providers: Arc::clone(&state.integration_providers),
        base_url: state.canonical_host.host().map(str::to_string),
    }
}

async fn settle(mirror: crate::calendar_mirror::ScheduledMirror, project_id: Uuid) {
    tokio::time::sleep(SETTLE).await;
    if let Ok(mut pending) = PENDING.lock() {
        pending.remove(&project_id);
    }
    if let Err(error) = mirror.reconcile(project_id, false, Utc::now()).await {
        tracing::warn!(%project_id, %error, "Google Calendar change notification: reconcile failed");
    }
}

/// Open a push channel on a matter's calendar when it has none, or its channel is on another calendar or expiring
/// soon, and stop the channels it replaces. A deployment with no HTTPS canonical host opens none.
///
/// # Errors
/// Reading the matter or its channels, or opening a channel, fails.
pub(crate) async fn ensure_channel(
    application_store: &store::application_store::ApplicationStore,
    calendar: &dyn cloud::CalendarService,
    project_id: Uuid,
    base_url: Option<&str>,
) -> Result<(), String> {
    let Some(address) = base_url.and_then(|base| calendar_watch::webhook_address(base, PATH))
    else {
        return Ok(());
    };
    let Some(calendar_id) = store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| error.to_string())?
        .and_then(|project| project.calendar_id)
    else {
        return Ok(());
    };
    let pg = PostgresDb::from_env()
        .await
        .map_err(|error| error.to_string())?;
    let channels = calendar_watch::for_project(&pg, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let now = Utc::now();
    let stale = if calendar_watch::needs_channel(channels.first(), &calendar_id, now) {
        let token = calendar_watch::new_token();
        let id = Uuid::now_v7();
        let watched = calendar
            .watch_events(&calendar_id, &id.to_string(), &address, &token)
            .await
            .map_err(|error| error.to_string())?;
        let channel = calendar_watch::Channel {
            id,
            project_id,
            calendar_id,
            resource_id: watched.resource_id,
            expires_at: watched.expires_at,
        };
        calendar_watch::record(&pg, &channel, &token)
            .await
            .map_err(|error| error.to_string())?;
        &channels[..]
    } else {
        &channels[1..]
    };
    for old in stale {
        // An expired channel is already gone at Google; forget it either way.
        if let Err(error) = calendar
            .stop_channel(&old.id.to_string(), &old.resource_id)
            .await
        {
            tracing::info!(channel = %old.id, %error, "stopping a replaced Google Calendar channel");
        }
        calendar_watch::forget(&pg, old.id)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use cloud::{calendar::FakeCalendar, CalendarService};

    use super::*;

    #[tokio::test]
    async fn a_notice_without_channel_headers_is_unknown_and_an_unreachable_store_asks_for_a_retry()
    {
        let state = crate::test_support::app_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        let unnamed = webhook(State(state.clone()), HeaderMap::new()).await;
        assert_eq!(unnamed, StatusCode::NOT_FOUND);
        let mut headers = HeaderMap::new();
        let id = Uuid::new_v4().to_string();
        headers.insert("x-goog-channel-id", id.parse().unwrap());
        headers.insert("x-goog-channel-token", "synthetic".parse().unwrap());
        let unreachable = webhook(State(state), headers).await;
        assert_eq!(unreachable, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn the_mirror_keeps_one_live_channel_per_matter_calendar() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (project_id, _) = store::test_support::seed_calendar_project().await;
            let pg = PostgresDb::application().await.unwrap();
            let calendar = FakeCalendar::default();
            let base = Some("navigator.example.com");
            // No calendar recorded yet, or no HTTPS host: nothing to watch.
            ensure_channel(&db, &calendar, project_id, base)
                .await
                .unwrap();
            assert!(calendar.channels().is_empty());
            let calendar_id = calendar
                .create_calendar("calendar-test", "UTC")
                .await
                .unwrap()
                .id;
            sqlx::query("UPDATE project SET calendar_id=$1 WHERE id=$2")
                .bind(&calendar_id)
                .bind(project_id)
                .execute(pg.pool())
                .await
                .unwrap();
            ensure_channel(&db, &calendar, project_id, None)
                .await
                .unwrap();
            assert!(calendar.channels().is_empty());

            ensure_channel(&db, &calendar, project_id, base)
                .await
                .unwrap();
            let open = calendar.channels();
            let (id, channel) = open.iter().next().unwrap();
            assert_eq!(
                channel.address,
                "https://navigator.example.com/webhook/google-calendar"
            );
            assert_eq!(channel.calendar_id, calendar_id);
            let id: Uuid = id.parse().unwrap();
            assert!(calendar_watch::verify(&pg, id, &channel.token, Utc::now())
                .await
                .unwrap()
                .is_some());
            // A live channel is kept.
            ensure_channel(&db, &calendar, project_id, base)
                .await
                .unwrap();
            assert_eq!(calendar.channels(), open);
            // Google's notices on that channel reach the matter: the first
            // only confirms it, a change schedules one settled reconcile.
            let logs = crate::test_tracing::capture_text();
            let state = crate::test_support::app_state(db.clone()).await;
            let mut headers = HeaderMap::new();
            headers.insert("x-goog-channel-id", id.to_string().parse().unwrap());
            headers.insert("x-goog-channel-token", channel.token.parse().unwrap());
            headers.insert("x-goog-resource-state", "sync".parse().unwrap());
            assert_eq!(
                webhook(State(state.clone()), headers.clone()).await,
                StatusCode::OK
            );
            assert!(!PENDING.lock().unwrap().contains(&project_id));
            headers.insert("x-goog-resource-state", "exists".parse().unwrap());
            for _ in 0..2 {
                assert_eq!(
                    webhook(State(state.clone()), headers.clone()).await,
                    StatusCode::OK
                );
            }
            assert!(PENDING.lock().unwrap().contains(&project_id));
            // The settled reconcile cannot reach the calendar, and says so.
            settle(mirror(&state), project_id).await;
            assert!(!PENDING.lock().unwrap().contains(&project_id));
            assert!(logs.text().contains("reconcile failed"));
            drop(logs);
            // One that reaches it settles without a warning.
            let mut providers = crate::integrations::FakeIntegrations::new();
            providers.calendar = calendar.clone();
            let mut reached = mirror(&state);
            reached.providers = Arc::new(providers);
            let logs = crate::test_tracing::capture_text();
            settle(reached, project_id).await;
            assert!(!logs.text().contains("reconcile failed"));
            // One expiring soon is replaced and stopped.
            sqlx::query("UPDATE calendar_watch_channels SET expires_at=now()+interval '1 day'")
                .execute(pg.pool())
                .await
                .unwrap();
            ensure_channel(&db, &calendar, project_id, base)
                .await
                .unwrap();
            let renewed = calendar.channels();
            assert_eq!(renewed.len(), 1);
            assert_ne!(renewed.keys().next(), open.keys().next());
            assert_eq!(
                calendar_watch::for_project(&pg, project_id)
                    .await
                    .unwrap()
                    .len(),
                1
            );
            // No failed read or write passes for a renewed channel.
            let calendar = std::sync::Arc::new(calendar);
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let (direct, calendar) = (pg.clone(), calendar.clone());
                Box::pin(async move {
                    sqlx::query(
                        "UPDATE calendar_watch_channels SET expires_at=now()+interval '1 day'",
                    )
                    .execute(direct.pool())
                    .await
                    .unwrap();
                    ensure_channel(&db, calendar.as_ref(), project_id, base)
                        .await
                        .is_err()
                })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
        })
        .await;
    }

    /// A notification without channel headers, or naming a channel no matter registered, is not acted on.
    #[tokio::test]
    async fn an_unverified_notification_is_refused() {
        store::test_support::with_postgres(async {
            let state = crate::test_support::app_state(
                store::application_store::ApplicationStore::uninitialized(),
            )
            .await;
            assert_eq!(
                webhook(State(state.clone()), HeaderMap::new()).await,
                StatusCode::NOT_FOUND
            );
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-goog-channel-id",
                Uuid::now_v7().to_string().parse().unwrap(),
            );
            headers.insert("x-goog-channel-token", "synthetic-token".parse().unwrap());
            let unknown = webhook(State(state), headers).await;
            assert_eq!(unknown, StatusCode::NOT_FOUND);
        })
        .await;
    }

    /// A watch the store cannot read or record is an error the caller sees,
    /// and no replaced channel is stopped before its successor is recorded.
    #[tokio::test]
    async fn an_unrecorded_channel_is_an_error_and_keeps_the_live_one() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, _) = store::test_support::seed_calendar_project().await;
            let calendar = FakeCalendar::default();
            let base = Some("navigator.example.com");
            let created = calendar.create_calendar("calendar-test", "UTC").await;
            store::projects::set_calendar_id(&db, project, &created.unwrap().id)
                .await
                .unwrap();
            ensure_channel(&db, &calendar, project, base).await.unwrap();
            let live = calendar.channels();
            sqlx::query("UPDATE calendar_watch_channels SET expires_at=now()+interval '1 day'")
                .execute(pg.pool())
                .await
                .unwrap();
            for table in ["project", "calendar_watch_channels"] {
                store::test_support::hide_table(&pg, table).await;
                let refused = ensure_channel(&db, &calendar, project, base).await;
                store::test_support::restore_table(&pg, table).await;
                assert!(refused.is_err());
                assert_eq!(calendar.channels(), live);
            }
            store::test_support::refuse_writes(&pg, "calendar_watch_channels").await;
            let refused = ensure_channel(&db, &calendar, project, base).await;
            store::test_support::accept_writes(&pg, "calendar_watch_channels").await;
            assert!(refused.is_err());
            let id = live.keys().next().unwrap();
            assert!(calendar.channels().contains_key(id));
            let unconfigured =
                Box::pin(async { ensure_channel(&db, &calendar, project, base).await.is_err() });
            assert!(store::faulty_postgres::refused_while_unconfigured(&pg, unconfigured).await);
            sqlx::query("UPDATE project SET calendar_id='missing@example.test' WHERE id=$1")
                .bind(project)
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(ensure_channel(&db, &calendar, project, base).await.is_err());

            let state = crate::test_support::app_state(db.clone()).await;
            let mut headers = HeaderMap::new();
            headers.insert("x-goog-channel-id", id.parse().unwrap());
            headers.insert("x-goog-channel-token", live[id].token.parse().unwrap());
            store::test_support::hide_table(&pg, "calendar_watch_channels").await;
            let unread = webhook(State(state), headers).await;
            store::test_support::restore_table(&pg, "calendar_watch_channels").await;
            assert_eq!(unread, StatusCode::SERVICE_UNAVAILABLE);
        })
        .await;
    }

    /// A replaced channel Google cannot be told to stop is forgotten anyway, and the live one stays.
    #[tokio::test]
    async fn a_replaced_channel_google_cannot_stop_is_forgotten() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, _) = store::test_support::seed_calendar_project().await;
            store::projects::set_calendar_id(&db, project, "synthetic-calendar")
                .await
                .unwrap();
            let now = Utc::now();
            let live = Uuid::now_v7();
            for (id, days) in [(live, 6), (Uuid::now_v7(), 1)] {
                let channel = calendar_watch::Channel {
                    id,
                    project_id: project,
                    calendar_id: "synthetic-calendar".into(),
                    resource_id: "synthetic-resource".into(),
                    expires_at: now + chrono::Duration::days(days),
                };
                calendar_watch::record(&pg, &channel, "synthetic")
                    .await
                    .unwrap();
            }
            let logs = crate::test_tracing::capture_text();
            let (_identity, google) = crate::deadline_scheduling::tests::cut_off_google().await;
            ensure_channel(&db, &google, project, Some("navigator.example.com"))
                .await
                .unwrap();
            assert!(logs
                .text()
                .contains("stopping a replaced Google Calendar channel"));
            let kept = calendar_watch::for_project(&pg, project).await.unwrap();
            assert_eq!(kept.iter().map(|row| row.id).collect::<Vec<_>>(), [live]);
        })
        .await;
    }

    /// A replaced channel the store cannot forget is an error, so the next
    /// pass tries again.
    #[tokio::test]
    async fn a_replaced_channel_that_cannot_be_forgotten_is_an_error() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, _) = store::test_support::seed_calendar_project().await;
            let calendar = FakeCalendar::default();
            let base = Some("navigator.example.com");
            ensure_channel(&db, &calendar, project, base).await.unwrap();
            assert!(calendar.channels().is_empty());
            let created = calendar.create_calendar("calendar-test", "UTC").await;
            store::projects::set_calendar_id(&db, project, &created.unwrap().id)
                .await
                .unwrap();
            ensure_channel(&db, &calendar, project, base).await.unwrap();
            sqlx::raw_sql(
                "UPDATE calendar_watch_channels SET expires_at=now()+interval '1 day';
                 CREATE FUNCTION refuse_forget() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN RAISE EXCEPTION 'refused'; END $$;
                 CREATE TRIGGER refuse_forget BEFORE DELETE ON calendar_watch_channels
                 FOR EACH ROW EXECUTE FUNCTION refuse_forget()",
            )
            .execute(pg.pool())
            .await
            .unwrap();
            assert!(ensure_channel(&db, &calendar, project, base).await.is_err());
            sqlx::raw_sql("DROP TRIGGER refuse_forget ON calendar_watch_channels")
                .execute(pg.pool())
                .await
                .unwrap();
        })
        .await;
    }
}
