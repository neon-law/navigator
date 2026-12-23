//! Watch the PostgreSQL physical backups and post to ops when one falls behind.
//!
//! The monitor reads the archive slot from `pg_replication_slots` and the
//! backup workloads from the Kubernetes API. The `navigator-postgres-backup-health`
//! probe checks the bucket's object ages under the backup identity, so this
//! pod never reads the bucket: it reads the probe's termination message.

use std::{sync::Arc, time::Duration};

use anyhow::Context as _;
use chrono::{DateTime, TimeDelta, Utc};
use dbos::{CancellationToken, StartOptions, StepOptions, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use store::{postgres::PostgresDb, wal_archive::ArchiveSlot};

use super::{required_channel, ScheduleStarter};
use crate::{notify::OPS_CHANNEL_ENV, SlackBot};

/// The archive name, from the `navigator-postgres-archive` `ConfigMap`, which
/// exists where the backup workloads run.
pub const ARCHIVE_ENV: &str = "NAVIGATOR_POSTGRES_ARCHIVE";
/// The namespace that holds the server, its backups, and this pod.
pub const NAMESPACE_ENV: &str = "NAVIGATOR_POSTGRES_NAMESPACE";
const MONITOR: &str = "PostgresBackupMonitor";
const BASE_CRONJOB: &str = "navigator-postgres-base-backup";
const WAL_ARCHIVE_APP: &str = "navigator-postgres-wal-archive";
const HEALTH_APP: &str = "navigator-postgres-backup-health";
const INTERVAL_SECONDS: i64 = 10 * 60;
const BASE_MAX_AGE: TimeDelta = TimeDelta::hours(26);
const DRILL_CRONJOB: &str = "navigator-postgres-restore-drill-weekly";
/// The drill runs weekly; a failure stays reported until the next run.
const DRILL_WINDOW: TimeDelta = TimeDelta::days(8);
const PROBE_MAX_AGE: TimeDelta = TimeDelta::minutes(30);
const RESTART_WINDOW: TimeDelta = TimeDelta::hours(1);
const SERVICE_ACCOUNT: &str = "/var/run/secrets/kubernetes.io/serviceaccount";

pub struct Context {
    postgres: PostgresDb,
    slack: Arc<dyn SlackBot>,
    channel: String,
    namespace: String,
}

impl Context {
    /// Enabled where the backup workloads run and the deployment has its Slack bot.
    pub fn from_lookup(
        postgres: PostgresDb,
        slack: Arc<dyn SlackBot>,
        real_bot: bool,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> anyhow::Result<Option<Self>> {
        if required_channel(&lookup, ARCHIVE_ENV).is_err() {
            return Ok(None);
        }
        if !real_bot {
            tracing::warn!("PostgreSQL backup monitor off: no deployment Slack bot");
            return Ok(None);
        }
        Ok(Some(Self {
            postgres,
            slack,
            channel: required_channel(&lookup, OPS_CHANNEL_ENV)?,
            namespace: required_channel(&lookup, NAMESPACE_ENV)?,
        }))
    }
}

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
pub enum MonitorError {
    #[error("PostgreSQL backup operations alert was not acknowledged")]
    Alert,
}

/// A source the monitor could not read.
struct Unreadable;

/// What one check saw.
struct Observation {
    slot: Result<Option<ArchiveSlot>, Unreadable>,
    workloads: Result<Workloads, Unreadable>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Workloads {
    receive_restarted: bool,
    base_job_failed: bool,
    drill_failed: bool,
    /// The newest probe run's problems; `None` when no probe finished lately.
    probe: Option<Vec<String>>,
}

fn problems(seen: &Observation) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut say = |problem: &str| out.push(problem.to_owned());
    match &seen.slot {
        Err(Unreadable) => say("the WAL archive slot could not be read"),
        Ok(None) => say("the WAL archive slot is missing"),
        Ok(Some(slot)) => {
            if !slot.active {
                say("the WAL archive slot is inactive");
            }
            if slot.wal_status.as_deref() != Some("reserved") {
                say("the WAL archive slot is not reserving WAL");
            }
        }
    }
    match &seen.workloads {
        Err(Unreadable) => say("the backup workloads could not be read"),
        Ok(workloads) => {
            if workloads.base_job_failed {
                say("a base backup Job failed in the last 26 hours");
            }
            if workloads.drill_failed {
                say("the weekly restore drill failed");
            }
            if workloads.receive_restarted {
                say("the WAL receiver restarted in the last hour");
            }
            match &workloads.probe {
                None => say("the backup health probe has not run in 30 minutes"),
                Some(found) => out.extend(found.iter().cloned()),
            }
        }
    }
    out
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    value
        .as_str()
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// The terminated states of one container across a list of pods.
fn terminations<'a>(
    pods: &'a Value,
    app: &'a str,
    container: &'a str,
) -> impl Iterator<Item = &'a Value> {
    pods["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |pod| pod["metadata"]["labels"]["app"] == app)
        .flat_map(|pod| {
            pod["status"]["containerStatuses"]
                .as_array()
                .into_iter()
                .flatten()
        })
        .filter(move |status| status["name"] == container)
}

/// Read the backup pods and the base backup Jobs the `CronJob` owns.
fn workloads(pods: &Value, jobs: &Value, now: DateTime<Utc>) -> Workloads {
    let receive_restarted = terminations(pods, WAL_ARCHIVE_APP, "receive")
        .filter_map(|status| timestamp(&status["lastState"]["terminated"]["finishedAt"]))
        .any(|at| now - at <= RESTART_WINDOW);
    let probe = terminations(pods, HEALTH_APP, "probe")
        .map(|status| &status["state"]["terminated"])
        .filter_map(|ended| Some((timestamp(&ended["finishedAt"])?, ended)))
        .filter(|(at, _)| now - *at <= PROBE_MAX_AGE)
        .max_by_key(|(at, _)| *at)
        .map(|(_, ended)| {
            if ended["exitCode"] == 0 {
                return Vec::new();
            }
            let found: Vec<String> = ended["message"]
                .as_str()
                .unwrap_or_default()
                .split(';')
                .map(str::trim)
                .filter(|problem| !problem.is_empty())
                .take(4)
                .map(|problem| problem.chars().take(120).collect())
                .collect();
            if found.is_empty() {
                vec!["the backup health probe failed".to_owned()]
            } else {
                found
            }
        });
    // A Job the named CronJob owns that failed within `window`.
    let failed = |cronjob: &str, window: TimeDelta| {
        jobs["items"].as_array().into_iter().flatten().any(|job| {
            let owned = job["metadata"]["ownerReferences"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|owner| owner["kind"] == "CronJob" && owner["name"] == cronjob);
            owned
                && job["status"]["conditions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|condition| {
                        condition["type"] == "Failed" && condition["status"] == "True"
                    })
                    .filter_map(|condition| timestamp(&condition["lastTransitionTime"]))
                    .any(|at| now - at <= window)
        })
    };
    let base_job_failed = failed(BASE_CRONJOB, BASE_MAX_AGE);
    let drill_failed = failed(DRILL_CRONJOB, DRILL_WINDOW);
    Workloads {
        receive_restarted,
        base_job_failed,
        drill_failed,
        probe,
    }
}

async fn read_workloads(namespace: &str, now: DateTime<Utc>) -> anyhow::Result<Workloads> {
    let host = std::env::var("KUBERNETES_SERVICE_HOST").context("not in a cluster")?;
    let port = std::env::var("KUBERNETES_SERVICE_PORT").unwrap_or_else(|_| "443".into());
    let token = tokio::fs::read_to_string(format!("{SERVICE_ACCOUNT}/token")).await?;
    let ca = tokio::fs::read(format!("{SERVICE_ACCOUNT}/ca.crt")).await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .add_root_certificate(reqwest::Certificate::from_pem(&ca)?)
        .build()?;
    let get = |path: String| {
        let request = client
            .get(format!("https://{host}:{port}{path}"))
            .bearer_auth(token.trim());
        async move {
            anyhow::Ok(
                request
                    .send()
                    .await?
                    .error_for_status()?
                    .json::<Value>()
                    .await?,
            )
        }
    };
    let (pods, jobs) = tokio::try_join!(
        get(format!(
            "/api/v1/namespaces/{namespace}/pods?labelSelector=app%20in%20%28{WAL_ARCHIVE_APP}%2C{HEALTH_APP}%29"
        )),
        get(format!("/apis/batch/v1/namespaces/{namespace}/jobs")),
    )?;
    Ok(workloads(&pods, &jobs, now))
}

async fn observe(context: &Context, now: DateTime<Utc>) -> Observation {
    let (slot, workloads) = tokio::join!(
        store::wal_archive::archive_slot(&context.postgres),
        read_workloads(&context.namespace, now)
    );
    Observation {
        slot: slot.map_err(|_| Unreadable),
        workloads: workloads.map_err(|_| Unreadable),
    }
}

async fn monitor(context: &Context, checked_at: DateTime<Utc>) -> dbos::Result<(), MonitorError> {
    let found = dbos::step("read-postgres-backup-health", || async {
        Ok(problems(&observe(context, checked_at).await))
    })
    .await?;
    alert(context.slack.as_ref(), &context.channel, checked_at, &found).await
}

/// The alert text and its correlation key. An unchanged set of problems
/// shares one key for the UTC day, so it posts once a day.
fn notice(found: &[String], checked_at: DateTime<Utc>) -> Option<(String, String, DateTime<Utc>)> {
    if found.is_empty() {
        return None;
    }
    let text = format!("PostgreSQL backups need attention: {}.", found.join("; "));
    let day = checked_at
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map_or(checked_at, |day| day.and_utc());
    let key = format!(
        "{MONITOR}:{}:{}",
        day.timestamp(),
        &cloud::git_bundle::sha256_hex(text.as_bytes())[..16]
    );
    Some((text, key, day))
}

async fn alert(
    slack: &dyn SlackBot,
    channel: &str,
    checked_at: DateTime<Utc>,
    found: &[String],
) -> dbos::Result<(), MonitorError> {
    let Some((text, key, day)) = notice(found, checked_at) else {
        tracing::info!("PostgreSQL backups are current");
        return Ok(());
    };
    tracing::warn!("{text}");
    dbos::step_with(
        "alert-postgres-backup-health",
        StepOptions {
            max_attempts: 3,
            interval: Duration::from_secs(10),
            ..StepOptions::default()
        },
        || async {
            if super::post_once_keyed(slack, channel, &text, &key, day).await {
                Ok(())
            } else {
                Err(dbos::Error::Application(MonitorError::Alert))
            }
        },
    )
    .await
}

type Scheduled = WorkflowRef<DateTime<Utc>, (), MonitorError>;

pub fn register(dbos: &DBOS, context: Context) -> dbos::Result<ScheduleStarter> {
    let context = Arc::new(context);
    let monitor = dbos.register_workflow(MONITOR, move |checked_at| {
        let context = Arc::clone(&context);
        async move { monitor(&context, checked_at).await }
    })?;
    Ok(Box::new(move |stop| tokio::spawn(schedule(monitor, stop))))
}

async fn schedule(monitor: Scheduled, stop: CancellationToken) {
    let mut last = None;
    loop {
        let now = Utc::now();
        let slot = DateTime::from_timestamp(
            now.timestamp().div_euclid(INTERVAL_SECONDS) * INTERVAL_SECONDS,
            0,
        )
        .unwrap_or(now);
        if last != Some(slot) {
            let id = format!("{MONITOR}:{}", slot.timestamp());
            let options = StartOptions {
                workflow_id: Some(&id),
                ..StartOptions::default()
            };
            if monitor.start_with(slot, options).await.is_ok() {
                last = Some(slot);
            } else {
                tracing::error!("PostgreSQL backup monitor admission failed");
            }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(60)) => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 12, 0, 0).unwrap()
    }

    fn slot(active: bool, wal_status: &str) -> ArchiveSlot {
        ArchiveSlot {
            active,
            wal_status: Some(wal_status.into()),
        }
    }

    fn healthy() -> Observation {
        Observation {
            slot: Ok(Some(slot(true, "reserved"))),
            workloads: Ok(Workloads {
                probe: Some(Vec::new()),
                ..Workloads::default()
            }),
        }
    }

    type Break = fn(&mut Observation);

    #[test]
    fn each_backup_failure_names_its_own_problem() {
        assert!(problems(&healthy()).is_empty());
        let cases: [(Break, &str); 9] = [
            (
                |seen| {
                    if let Ok(workloads) = &mut seen.workloads {
                        workloads.drill_failed = true;
                    }
                },
                "the weekly restore drill failed",
            ),
            (
                |seen| seen.slot = Ok(Some(slot(false, "reserved"))),
                "the WAL archive slot is inactive",
            ),
            (
                |seen| seen.slot = Ok(Some(slot(true, "lost"))),
                "the WAL archive slot is not reserving WAL",
            ),
            (
                |seen| seen.slot = Ok(None),
                "the WAL archive slot is missing",
            ),
            (
                |seen| seen.slot = Err(Unreadable),
                "the WAL archive slot could not be read",
            ),
            (
                |seen| seen.workloads = Err(Unreadable),
                "the backup workloads could not be read",
            ),
            (
                |seen| {
                    if let Ok(workloads) = &mut seen.workloads {
                        workloads.base_job_failed = true;
                    }
                },
                "a base backup Job failed in the last 26 hours",
            ),
            (
                |seen| {
                    if let Ok(workloads) = &mut seen.workloads {
                        workloads.receive_restarted = true;
                    }
                },
                "the WAL receiver restarted in the last hour",
            ),
            (
                |seen| {
                    if let Ok(workloads) = &mut seen.workloads {
                        workloads.probe = None;
                    }
                },
                "the backup health probe has not run in 30 minutes",
            ),
        ];
        for (break_it, expected) in cases {
            let mut seen = healthy();
            break_it(&mut seen);
            assert_eq!(problems(&seen), [expected]);
        }
    }

    #[test]
    fn workloads_read_recent_restarts_owned_job_failures_and_the_newest_probe() {
        let pods = |restarted: &str, probes: Value| {
            let mut items = vec![json!({
                "metadata": { "labels": { "app": WAL_ARCHIVE_APP } },
                "status": { "containerStatuses": [
                    { "name": "upload", "lastState": { "terminated": { "finishedAt": "2026-12-17T11:59:00Z" } } },
                    { "name": "receive", "lastState": { "terminated": { "finishedAt": restarted } } },
                ] },
            })];
            items.extend(probes.as_array().cloned().unwrap_or_default());
            json!({ "items": items })
        };
        let probe = |finished: &str, code: u8, message: &str| {
            json!({
                "metadata": { "labels": { "app": HEALTH_APP } },
                "status": { "containerStatuses": [{ "name": "probe", "state": { "terminated": {
                    "finishedAt": finished, "exitCode": code, "message": message,
                } } }] },
            })
        };
        let jobs = |owner: &str, at: &str| {
            json!({ "items": [{
                "metadata": { "ownerReferences": [{ "kind": "CronJob", "name": owner }] },
                "status": { "conditions": [{ "type": "Failed", "status": "True", "lastTransitionTime": at }] },
            }] })
        };
        let stale =
            "no base backup has completed in 26 hours;no WAL has been archived in 30 minutes";
        let quiet = workloads(
            &pods(
                "2026-12-17T10:00:00Z",
                json!([
                    probe("2026-12-17T11:40:00Z", 1, stale),
                    probe("2026-12-17T11:50:00Z", 0, ""),
                ]),
            ),
            &jobs("other", "2026-12-17T11:00:00Z"),
            now(),
        );
        assert!(!quiet.receive_restarted && !quiet.base_job_failed);
        assert_eq!(quiet.probe, Some(Vec::new()));
        let old = workloads(
            &pods(
                "2026-12-17T10:00:00Z",
                json!([probe("2026-12-17T11:20:00Z", 0, "")]),
            ),
            &jobs(BASE_CRONJOB, "2026-12-16T09:00:00Z"),
            now(),
        );
        assert!(!old.base_job_failed);
        assert_eq!(old.probe, None, "a probe older than 30 minutes has not run");
        let loud = workloads(
            &pods(
                "2026-12-17T11:30:00Z",
                json!([probe("2026-12-17T11:50:00Z", 1, stale)]),
            ),
            &jobs(BASE_CRONJOB, "2026-12-17T09:40:00Z"),
            now(),
        );
        assert!(loud.receive_restarted && loud.base_job_failed && !loud.drill_failed);
        let drill = workloads(
            &json!({}),
            &jobs(DRILL_CRONJOB, "2026-12-12T09:00:00Z"),
            now(),
        );
        assert!(drill.drill_failed && !drill.base_job_failed);
        assert_eq!(
            loud.probe,
            Some(vec![
                "no base backup has completed in 26 hours".to_owned(),
                "no WAL has been archived in 30 minutes".to_owned(),
            ])
        );
        let silent = workloads(
            &pods(
                "2026-12-17T10:00:00Z",
                json!([probe("2026-12-17T11:50:00Z", 1, " ; ")]),
            ),
            &json!({}),
            now(),
        );
        assert_eq!(
            silent.probe,
            Some(vec!["the backup health probe failed".to_owned()])
        );
    }

    #[tokio::test]
    async fn health_alerts_nothing_and_an_unlaunched_monitor_stops_with_its_token() {
        let slack = crate::notify::CapturingSlackBot::new();
        alert(&slack, "C000FIXTURE", now(), &[]).await.unwrap();
        assert!(slack.posted_messages().is_empty());
        let dbos = dbos::DBOS::new(super::super::config(
            "postgres://example.invalid/navigator",
            "backup-monitor-test",
        ));
        let monitor: Scheduled = dbos
            .register_workflow(MONITOR, |_: DateTime<Utc>| std::future::pending())
            .unwrap();
        let stop = CancellationToken::new();
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), schedule(monitor, stop))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_unchanged_problem_posts_once_a_day_and_health_posts_nothing() {
        assert!(notice(&[], now()).is_none());
        let found = ["the WAL archive slot is inactive".to_owned()];
        let slack = crate::notify::CapturingSlackBot::new();
        for minutes in [0, 10] {
            let (text, key, day) = notice(&found, now() + TimeDelta::minutes(minutes)).unwrap();
            assert!(super::super::post_once_keyed(&slack, "C000FIXTURE", &text, &key, day).await);
        }
        assert_eq!(
            slack.posted_messages(),
            [(
                "C000FIXTURE".to_owned(),
                "PostgreSQL backups need attention: the WAL archive slot is inactive.".to_owned()
            )]
        );
    }

    #[tokio::test]
    async fn the_monitor_runs_only_where_backups_run_and_with_a_bot() -> anyhow::Result<()> {
        let port = store::test_support::postgres_test_port();
        let database =
            std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE").unwrap_or_else(|_| "smoke".into());
        let url =
            format!("postgresql://postgres:synthetic@127.0.0.1:{port}/{database}?sslmode=disable");
        let postgres = PostgresDb::connect(url.parse()?).await?;
        let slack: Arc<dyn SlackBot> = Arc::new(crate::notify::CapturingSlackBot::new());
        let settings = [
            (ARCHIVE_ENV, "navigator-postgres-pg18"),
            (NAMESPACE_ENV, "navigator"),
            (OPS_CHANNEL_ENV, "C000FIXTURE"),
        ];
        let lookup = |missing: &str, key: &str| {
            settings
                .iter()
                .find(|(name, _)| *name == key && *name != missing)
                .map(|(_, value)| (*value).to_owned())
        };
        let configured = |missing: &'static str, bot| {
            Context::from_lookup(postgres.clone(), Arc::clone(&slack), bot, move |key| {
                lookup(missing, key)
            })
        };
        assert!(configured(ARCHIVE_ENV, true)?.is_none());
        assert!(configured("", false)?.is_none());
        for missing in [NAMESPACE_ENV, OPS_CHANNEL_ENV] {
            assert!(configured(missing, true).is_err(), "{missing}");
        }
        assert!(configured("", true)?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_monitor_start_waits_and_an_undelivered_alert_fails_the_check() {
        use sqlx::ConnectOptions;
        let dbos = dbos::DBOS::new(super::super::config(
            "postgres://example.invalid/navigator",
            "backup-monitor-refused",
        ));
        let monitor: Scheduled = dbos
            .register_workflow(MONITOR, |_: DateTime<Utc>| std::future::pending())
            .unwrap();
        let stop = CancellationToken::new();
        let task = tokio::spawn(schedule(monitor, stop.clone()));
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert!(!task.is_finished());
        stop.cancel();
        task.await.unwrap();

        store::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = dbos::DBOS::new(super::super::config(url.as_str(), "backup-alert"));
            let check: Scheduled = dbos
                .register_workflow(MONITOR, |checked_at: DateTime<Utc>| async move {
                    let slack =
                        crate::SlackBotClient::with_base_url("synthetic", "http://127.0.0.1:1");
                    let found = ["the WAL archive slot is inactive".to_owned()];
                    alert(&slack, "C000FIXTURE", checked_at, &found).await
                })
                .unwrap();
            dbos.launch().await.unwrap();
            assert!(check.run(now()).await.is_err());
            dbos.shutdown().await;
        })
        .await;
    }
}
