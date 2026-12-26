//! Reads a Firm's matter calendars into the snapshots the Court Dates page shows, hourly and on a lawyer's request.

use std::time::Duration;

use axum::extract::State;
use axum::response::Redirect;
use axum::Extension;
use chrono::{DateTime, TimeDelta, Utc};
use futures::{stream, StreamExt};
use store::project_calendar_snapshot::{self as snapshots, Target};
use uuid::Uuid;
use workflows::dbos_engine::project_calendar::{SnapshotReport, SnapshotSync, SyncError};

use crate::api::{ApiError, ApiState, LawyerSession};
use crate::calendar_mirror::{failed, provider_error, sync_error};
use crate::hearing_coverage::db_error;
use crate::integrations::IntegrationProviders;

/// Matter calendars read at once.
const READS: usize = 8;
/// A calendar slower than this keeps its last snapshot instead of holding the run.
const READ_LIMIT: Duration = Duration::from_secs(10);
/// Trials are set years out, and the page can look back.
const DAYS_BACK: i64 = 366;
const DAYS_AHEAD: i64 = 5 * 366;

/// Read every matter calendar of one Firm, through one calendar client so the run mints one delegated token.
/// A calendar that cannot be read keeps its last snapshot.
pub(crate) async fn sync(
    application_store: &store::application_store::ApplicationStore,
    providers: &dyn IntegrationProviders,
    firm_id: Uuid,
    now: DateTime<Utc>,
) -> Result<SnapshotReport, SyncError> {
    let pg = store::attorney_calendars::postgres()
        .await
        .map_err(failed("reading matter calendars to sync"))?;
    let targets = snapshots::targets(&pg, firm_id)
        .await
        .map_err(failed("reading matter calendars to sync"))?;
    let Some(first) = targets.first() else {
        return Ok(SnapshotReport {
            synced: 0,
            failed: 0,
        });
    };
    let calendar = providers
        .calendar(application_store, first.project_id)
        .await
        .map_err(|error| sync_error(error.slug()))?;
    let from = (now - TimeDelta::days(DAYS_BACK)).fixed_offset();
    let through = (now + TimeDelta::days(DAYS_AHEAD)).fixed_offset();
    let (calendar, pg) = (calendar.as_ref(), &pg);
    let total = targets.len();
    let read = |target: Target| async move {
        let events = tokio::time::timeout(
            READ_LIMIT,
            calendar.project_events(&target.code, &target.calendar_id, from, through),
        )
        .await
        .map_err(failed("waiting for a matter calendar"))?
        .map_err(provider_error)?
        .ok_or(sync_error("verifying a matter calendar"))?;
        let events: Vec<_> = events
            .iter()
            .filter_map(crate::hearing_coverage::court_event)
            .collect();
        snapshots::save(pg, &target, &events)
            .await
            .map_err(failed("saving a matter calendar snapshot"))
    };
    let failures: Vec<SyncError> = stream::iter(targets.into_iter().map(read).collect::<Vec<_>>())
        .buffer_unordered(READS)
        .filter_map(|result| async { result.err() })
        .collect()
        .await;
    let failed = failures.len();
    let synced = total - failed;
    match failures.into_iter().next() {
        Some(error) if synced == 0 => Err(error),
        Some(error) => {
            tracing::warn!(%firm_id, synced, failed, %error, "some matter calendars did not sync");
            Ok(SnapshotReport { synced, failed })
        }
        None => Ok(SnapshotReport { synced, failed }),
    }
}

/// `POST /app/lawyer/hearings/sync`: read the Firm's matter calendars now, then show the board.
/// The board dates its calendars, so a run that fails or outlasts the wait is visible there.
pub(crate) async fn request(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    sync: Option<Extension<SnapshotSync>>,
) -> Result<Redirect, ApiError> {
    if session.source == crate::session::SessionSource::Ci {
        return Err(ApiError::Forbidden);
    }
    let brand = views::brand::brand_key();
    let firm = store::firms::firm_id_for_brand_key(&state.application_store, brand.as_str())
        .await
        .map_err(db_error)?
        .ok_or(ApiError::Db("host brand has no Firm".into()))?;
    let Extension(sync) = sync.unwrap_or_default();
    if let Err(error) = sync.request(firm, Utc::now()).await {
        tracing::warn!(%firm, %error, "a requested calendar sync did not finish");
    }
    Ok(Redirect::to(webapp::app_chrome::HEARINGS_PATH))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::FakeIntegrations;
    use cloud::calendar::CalendarService;
    use store::application_store::ApplicationStore;
    use workflows::dbos_engine::project_calendar::Source;

    /// A calendar that cannot be verified keeps its last snapshot, and a run that read nothing fails so it is retried.
    #[tokio::test]
    async fn an_unread_calendar_keeps_its_last_snapshot() {
        store::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "snapshot").await;
            let providers = std::sync::Arc::new(FakeIntegrations::new());
            let source = crate::calendar_mirror::MembershipSource {
                application_store: db.clone(),
                providers: providers.clone(),
                base_url: None,
                snapshot_sync: SnapshotSync::default(),
            };
            let run = || source.snapshot(firm);
            let nothing = SnapshotReport {
                synced: 0,
                failed: 0,
            };
            assert_eq!(run().await.unwrap(), nothing);

            let (mut ids, mut calendars) = (Vec::new(), Vec::new());
            for name in ["Readable matter", "Deleted calendar matter"] {
                let project =
                    store::test_support::seed_project_on_firm(&db, Some(firm), name).await;
                let calendar = providers
                    .calendar
                    .create_calendar(&project.code, "America/Los_Angeles")
                    .await
                    .unwrap();
                store::projects::set_calendar_id(&db, project.id, &calendar.id)
                    .await
                    .unwrap();
                ids.push(project.id);
                calendars.push(calendar.id);
            }
            assert_eq!(source.firms().await.unwrap(), vec![firm]);
            assert_eq!(run().await.unwrap().synced, 2);
            let first = snapshots::for_projects(&pg, &ids).await.unwrap();

            providers.calendar.delete(&calendars[1]);
            let partial = SnapshotReport {
                synced: 1,
                failed: 1,
            };
            assert_eq!(run().await.unwrap(), partial);
            let second = snapshots::for_projects(&pg, &ids).await.unwrap();
            assert_eq!(second[&ids[1]], first[&ids[1]]);
            assert!(second[&ids[0]].synced_at > first[&ids[0]].synced_at);

            providers.calendar.delete(&calendars[0]);
            assert!(run().await.is_err());

            // A Firm with no calendar provider, then a database that cannot be read, fail the run.
            let unconfigured = crate::calendar_mirror::MembershipSource {
                application_store: db.clone(),
                providers: std::sync::Arc::new(
                    crate::integrations::UnconfiguredIntegrations::default(),
                ),
                base_url: None,
                snapshot_sync: SnapshotSync::default(),
            };
            assert!(unconfigured.snapshot(firm).await.is_err());
            sqlx::query("ALTER TABLE project RENAME COLUMN calendar_id TO moved_calendar_id")
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(source.firms().await.is_err());
            assert!(run().await.is_err());
        })
        .await;
    }

    /// The button returns to the board even when no sync can run, and only a signed-in lawyer may press it.
    #[tokio::test]
    async fn a_sync_request_returns_to_the_board() {
        store::test_support::with_postgres(async {
            let db = ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let state = crate::expense_forms::tests::api_state(db).await;
            let lawyer = crate::SessionData::fresh("synthetic-sync", store::persons::Role::Lawyer);
            let press = |session| request(State(state.clone()), LawyerSession(session), None);
            let ci = crate::SessionData {
                source: crate::session::SessionSource::Ci,
                ..lawyer.clone()
            };
            assert!(matches!(press(ci).await, Err(ApiError::Forbidden)));
            let shown = axum::response::IntoResponse::into_response(press(lawyer).await.unwrap());
            assert_eq!(
                shown.headers()[axum::http::header::LOCATION],
                webapp::app_chrome::HEARINGS_PATH
            );
        })
        .await;
    }
}
