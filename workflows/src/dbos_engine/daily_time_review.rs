//! Schedule the Billing page's daily Time Entry review in DBOS.

use chrono::{DateTime, Utc};
use dbos::{ScheduleSpec, ScheduledWorkflowInput, StepOptions, DBOS};
use serde::{Deserialize, Serialize};
use store::postgres::PostgresDb;
use store::time_review::TIME_ZONE;

const SCHEDULE: &str = "daily-time-review";

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
#[error("the daily Time Entry review could not be captured")]
struct CaptureError;

pub(super) fn register(dbos: &DBOS, postgres: PostgresDb) -> dbos::Result<ScheduleSpec> {
    let workflow =
        dbos.register_workflow("DailyTimeReview", move |input: ScheduledWorkflowInput| {
            let postgres = postgres.clone();
            async move {
                let cutoff = DateTime::<Utc>::from(input.scheduled_time);
                let day = cutoff.with_timezone(&TIME_ZONE).date_naive();
                dbos::step_with(
                    "capture-time-review",
                    StepOptions {
                        max_attempts: 5,
                        ..StepOptions::default()
                    },
                    move || {
                        let postgres = postgres.clone();
                        async move {
                            store::time_review::capture(&postgres, day, cutoff)
                                .await
                                .map_err(|error| {
                                    tracing::error!(%day, %error, "daily Time Entry review failed");
                                    dbos::Error::Application(CaptureError)
                                })
                        }
                    },
                )
                .await
            }
        })?;
    let mut spec = ScheduleSpec::new(SCHEDULE, &workflow, "0 17 * * *", &())?;
    spec.cron_timezone = Some(TIME_ZONE.name().to_owned());
    spec.automatic_backfill = true;
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::{CaptureError, SCHEDULE};
    use chrono::{DateTime, Utc};
    use dbos::DBOS;
    use sqlx::postgres::{PgConnectOptions, PgSslMode};
    use store::test_support::{postgres_test_port, PostgresFixture};
    use uuid::Uuid;

    #[tokio::test]
    async fn native_schedule_captures_five_eastern_across_the_dst_change() {
        let port = postgres_test_port();
        let fixture = PostgresFixture::create(
            PgConnectOptions::new()
                .host("127.0.0.1")
                .port(port)
                .username("postgres")
                .password("synthetic")
                .database("smoke")
                .ssl_mode(PgSslMode::Disable),
        )
        .await
        .unwrap();
        let pg = fixture.postgres();
        let url = format!(
            "postgres://postgres:synthetic@127.0.0.1:{port}/{}",
            fixture.database()
        );
        let runtime = DBOS::new(super::super::config(&url, "synthetic-time-review"));
        super::super::launch_with_native_schedules(&runtime, None, Some(pg.clone()))
            .await
            .unwrap();

        let start = "2026-10-31T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let end = "2026-11-02T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let runs = runtime
            .backfill_schedule::<(), CaptureError>(SCHEDULE, start.into(), end.into())
            .await
            .unwrap();
        assert_eq!(runs.len(), 2);
        for run in runs {
            tokio::time::timeout(std::time::Duration::from_secs(20), run.result())
                .await
                .unwrap()
                .unwrap();
        }
        let cutoffs: Vec<DateTime<Utc>> =
            sqlx::query_scalar("SELECT cutoff_at FROM daily_time_review ORDER BY performed_on")
                .fetch_all(pg.pool())
                .await
                .unwrap();
        let expected = ["2026-10-31T21:00:00Z", "2026-11-01T22:00:00Z"]
            .map(|value| value.parse::<DateTime<Utc>>().unwrap());
        assert_eq!(cutoffs, expected);
        assert_eq!(
            store::time_review::for_attorney(pg, start.date_naive(), Uuid::nil(), &[])
                .await
                .unwrap(),
            Some(0)
        );

        // A review the database refuses is logged and captured on the retry.
        let logs = crate::test_logs::capture();
        store::test_support::hide_table(pg, "daily_time_review").await;
        let next = "2026-11-03T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let mut runs = runtime
            .backfill_schedule::<(), CaptureError>(SCHEDULE, end.into(), next.into())
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !logs.text().contains("daily Time Entry review failed") {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            store::test_support::restore_table(pg, "daily_time_review").await;
            runs.remove(0).result().await.unwrap();
        })
        .await
        .unwrap();
        runtime.shutdown().await;
        fixture.close().await.unwrap();
    }

    #[tokio::test]
    async fn startup_deletes_a_schedule_no_executor_registers() {
        let port = postgres_test_port();
        let fixture = PostgresFixture::create(
            PgConnectOptions::new()
                .host("127.0.0.1")
                .port(port)
                .username("postgres")
                .password("synthetic")
                .database("smoke")
                .ssl_mode(PgSslMode::Disable),
        )
        .await
        .unwrap();
        let url = format!(
            "postgres://postgres:synthetic@127.0.0.1:{port}/{}",
            fixture.database()
        );
        let settings = super::super::config(&url, "synthetic-unregistered-schedule");
        let [retired] = super::super::UNREGISTERED_SCHEDULES;
        let earlier = DBOS::new(settings.clone());
        let workflow: dbos::WorkflowRef<dbos::ScheduledWorkflowInput<()>, (), CaptureError> =
            crate::dbos_engine::schedule_loop_tests::stub(&earlier, "Retired");
        earlier.launch().await.unwrap();
        earlier
            .apply_schedules(&[
                dbos::ScheduleSpec::new(retired, &workflow, "44 4 * * *", &()).unwrap(),
            ])
            .await
            .unwrap();
        assert!(earlier.get_schedule(retired).await.unwrap().is_some());
        earlier.shutdown().await;

        let runtime = DBOS::new(settings);
        super::super::launch_with_native_schedules(&runtime, None, None)
            .await
            .unwrap();
        assert!(runtime.get_schedule(retired).await.unwrap().is_none());
        runtime.shutdown().await;
        fixture.close().await.unwrap();
    }
}
