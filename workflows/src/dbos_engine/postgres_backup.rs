//! Watch the PostgreSQL physical backups and post to ops when one falls behind.
//!
//! The monitor reads the archive slot from `pg_replication_slots` and the
//! backup workloads from the Kubernetes API. The `navigator-postgres-backup-health`
//! probe checks the bucket's object ages under the backup identity, so this
//! pod never reads the bucket: it reads the probe's termination message.

use std::{path::Path, sync::Arc, time::Duration};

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
const ALERT: &str = "PostgresBackupAlert";
const BASE_CRONJOB: &str = "navigator-postgres-base-backup";
const WAL_ARCHIVE_APP: &str = "navigator-postgres-wal-archive";
const HEALTH_APP: &str = "navigator-postgres-backup-health";
const TICK: Duration = Duration::from_secs(60);
const INTERVAL_SECONDS: i64 = 10 * 60;
const BASE_MAX_AGE: TimeDelta = TimeDelta::hours(26);
const DRILL_CRONJOB: &str = "navigator-postgres-restore-drill-weekly";
/// The newest completed drill governs the alert within one weekly interval.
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
    let outcomes = |cronjob: &'static str, window: TimeDelta| {
        jobs["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(move |job| {
                job["metadata"]["ownerReferences"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|owner| owner["kind"] == "CronJob" && owner["name"] == cronjob)
            })
            .flat_map(|job| job["status"]["conditions"].as_array().into_iter().flatten())
            .filter_map(move |condition| {
                if condition["status"] != "True" {
                    return None;
                }
                let failed = match condition["type"].as_str()? {
                    "Failed" => true,
                    "Complete" => false,
                    _ => return None,
                };
                let at = timestamp(&condition["lastTransitionTime"])?;
                (now - at <= window).then_some((at, failed))
            })
    };
    let base_job_failed = outcomes(BASE_CRONJOB, BASE_MAX_AGE).any(|(_, failed)| failed);
    let drill_failed = outcomes(DRILL_CRONJOB, DRILL_WINDOW)
        .max()
        .is_some_and(|(_, failed)| failed);
    Workloads {
        receive_restarted,
        base_job_failed,
        drill_failed,
        probe,
    }
}

async fn read_workloads(
    env: &(dyn Fn(&str) -> Option<String> + Sync),
    mount: &Path,
    namespace: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<Workloads> {
    ClusterApi::from_pod(env, mount)
        .await?
        .workloads(namespace, now)
        .await
}

/// The Kubernetes API as this pod's service account reads it.
struct ClusterApi {
    client: reqwest::Client,
    base: String,
    token: String,
}

impl ClusterApi {
    async fn from_pod(
        env: &(dyn Fn(&str) -> Option<String> + Sync),
        mount: &Path,
    ) -> anyhow::Result<Self> {
        let host = env("KUBERNETES_SERVICE_HOST").context("not in a cluster")?;
        let port = env("KUBERNETES_SERVICE_PORT").unwrap_or_else(|| "443".into());
        let token = tokio::fs::read_to_string(mount.join("token")).await?;
        let ca = tokio::fs::read(mount.join("ca.crt")).await?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .add_root_certificate(reqwest::Certificate::from_pem(&ca)?)
            .build()?;
        Ok(Self {
            client,
            base: format!("https://{host}:{port}"),
            token,
        })
    }

    async fn workloads(&self, namespace: &str, now: DateTime<Utc>) -> anyhow::Result<Workloads> {
        let get = |path: String| {
            let request = self
                .client
                .get(format!("{}{path}", self.base))
                .bearer_auth(self.token.trim());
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
}

async fn observe(context: &Context, now: DateTime<Utc>) -> Observation {
    let (slot, workloads) = tokio::join!(
        store::wal_archive::archive_slot(&context.postgres),
        read_workloads(
            &|key| std::env::var(key).ok(),
            Path::new(SERVICE_ACCOUNT),
            &context.namespace,
            now
        )
    );
    Observation {
        slot: slot.map_err(|_| Unreadable),
        workloads: workloads.map_err(|_| Unreadable),
    }
}

async fn monitor(
    context: &Context,
    delivery: &AlertDelivery,
    checked_at: DateTime<Utc>,
) -> dbos::Result<(), MonitorError> {
    let found = dbos::step("read-postgres-backup-health", || async {
        Ok(problems(&observe(context, checked_at).await))
    })
    .await?;
    deliver_notice(delivery, checked_at, &found).await
}

async fn deliver_notice(
    delivery: &AlertDelivery,
    checked_at: DateTime<Utc>,
    found: &[String],
) -> dbos::Result<(), MonitorError> {
    let Some((text, key, day)) = notice(found, checked_at) else {
        tracing::info!("PostgreSQL backups are current");
        return Ok(());
    };
    tracing::warn!("{text}");
    delivery
        .run_with(
            (text, key.clone(), day),
            dbos::RunOptions {
                workflow_id: Some(&key),
                ..dbos::RunOptions::default()
            },
        )
        .await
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
    text: &str,
    key: &str,
    day: DateTime<Utc>,
) -> dbos::Result<(), MonitorError> {
    dbos::step_with(
        "alert-postgres-backup-health",
        StepOptions {
            max_attempts: 3,
            interval: Duration::from_secs(10),
            ..StepOptions::default()
        },
        || async {
            if super::post_once_keyed(slack, channel, text, key, day).await {
                Ok(())
            } else {
                Err(dbos::Error::Application(MonitorError::Alert))
            }
        },
    )
    .await
}

type Scheduled = WorkflowRef<DateTime<Utc>, (), MonitorError>;
type AlertDelivery = WorkflowRef<(String, String, DateTime<Utc>), (), MonitorError>;

fn register_alert(
    dbos: &DBOS,
    slack: Arc<dyn SlackBot>,
    channel: String,
) -> dbos::Result<AlertDelivery> {
    dbos.register_workflow(ALERT, move |(text, key, day): (String, String, _)| {
        let slack = Arc::clone(&slack);
        let channel = channel.clone();
        async move { alert(slack.as_ref(), &channel, &text, &key, day).await }
    })
}

pub fn register(dbos: &DBOS, context: Context) -> dbos::Result<ScheduleStarter> {
    let delivery = register_alert(dbos, Arc::clone(&context.slack), context.channel.clone())?;
    let context = Arc::new(context);
    let monitor = dbos.register_workflow(MONITOR, move |checked_at| {
        let context = Arc::clone(&context);
        let delivery = delivery.clone();
        async move { monitor(&context, &delivery, checked_at).await }
    })?;
    Ok(Box::new(move |stop| {
        tokio::spawn(schedule(monitor, TICK, stop))
    }))
}

async fn schedule(monitor: Scheduled, tick: Duration, stop: CancellationToken) {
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
            () = tokio::time::sleep(tick) => {},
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

    #[test]
    fn a_newer_completed_retry_clears_the_restore_alert() {
        let job = |owner: &str, outcome: &str, at: &str| {
            json!({
                "metadata": { "ownerReferences": [{ "kind": "CronJob", "name": owner }] },
                "status": { "conditions": [{
                    "type": outcome, "status": "True", "lastTransitionTime": at
                }] },
            })
        };
        let mut withdrawn = job(DRILL_CRONJOB, "Complete", "2026-12-17T11:50:00Z");
        withdrawn["status"]["conditions"][0]["status"] = "False".into();
        let suspended = job(DRILL_CRONJOB, "Suspended", "2026-12-17T11:55:00Z");
        let failed = job(DRILL_CRONJOB, "Failed", "2026-12-17T10:00:00Z");
        let passed = job(DRILL_CRONJOB, "Complete", "2026-12-17T11:00:00Z");
        let unrelated = job("other", "Complete", "2026-12-17T11:30:00Z");
        let newer_failure = job(DRILL_CRONJOB, "Failed", "2026-12-17T11:45:00Z");
        let drill_failed =
            |items| workloads(&json!({}), &json!({ "items": items }), now()).drill_failed;

        assert!(drill_failed(vec![failed.clone(), unrelated]));
        assert!(
            drill_failed(vec![failed.clone(), withdrawn, suspended]),
            "only a finished retry clears the alert"
        );
        assert!(!drill_failed(vec![passed.clone(), failed]));
        assert!(drill_failed(vec![passed, newer_failure]));
    }

    #[tokio::test]
    async fn an_unlaunched_monitor_stops_with_its_token() {
        let dbos = dbos::DBOS::new(super::super::config(
            "postgres://example.invalid/navigator",
            "backup-monitor-test",
        ));
        let monitor: Scheduled = crate::dbos_engine::schedule_loop_tests::stub(&dbos, MONITOR);
        let stop = CancellationToken::new();
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), schedule(monitor, TICK, stop))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_unchanged_problem_posts_once_even_when_slack_history_has_no_receipt() {
        use sqlx::ConnectOptions;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        store::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = DBOS::new(super::super::config(url.as_str(), "backup-alert-test"));
            let slack = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/conversations.history"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "ok": true, "messages": [], "has_more": false
                })))
                .expect(2)
                .mount(&slack)
                .await;
            Mock::given(method("POST"))
                .and(path("/chat.postMessage"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "ok": true, "channel": "C000FIXTURE", "ts": "123.000001"
                })))
                .expect(2)
                .mount(&slack)
                .await;
            let bot = Arc::new(crate::notify::SlackBotClient::with_base_url(
                "synthetic-token",
                slack.uri(),
            ));
            let delivery = register_alert(&dbos, bot, "C000FIXTURE".to_owned()).unwrap();
            let check = dbos
                .register_workflow(
                    "test-backup-health-check",
                    move |(at, found): (_, Vec<String>)| {
                        let delivery = delivery.clone();
                        async move { deliver_notice(&delivery, at, &found).await }
                    },
                )
                .unwrap();
            dbos.launch().await.unwrap();

            check.run((now(), Vec::new())).await.unwrap();
            let found = vec!["the WAL archive slot is inactive".to_owned()];
            for checked_at in [
                now(),
                now() + TimeDelta::minutes(10),
                now() + TimeDelta::days(1),
            ] {
                check.run((checked_at, found.clone())).await.unwrap();
            }
            dbos.shutdown().await;
            slack.verify().await;
        })
        .await;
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
        let monitor: Scheduled = crate::dbos_engine::schedule_loop_tests::stub(&dbos, MONITOR);
        let stop = CancellationToken::new();
        let task = tokio::spawn(schedule(monitor, TICK, stop.clone()));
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
                    let (text, key, day) = notice(&found, checked_at).unwrap();
                    alert(&slack, "C000FIXTURE", &text, &key, day).await
                })
                .unwrap();
            dbos.launch().await.unwrap();
            assert!(check.run(now()).await.is_err());
            dbos.shutdown().await;
        })
        .await;
    }

    /// The monitor reads its own namespace with the pod's token, and a refused
    /// read is an error, never a healthy cluster.
    #[tokio::test]
    async fn the_cluster_is_read_with_the_pod_token_and_a_refusal_is_unreadable() {
        use wiremock::matchers::{header, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let bearer = format!("Bearer {}", "synthetic");
        Mock::given(path("/api/v1/namespaces/sample/pods"))
            .and(query_param(
                "labelSelector",
                format!("app in ({WAL_ARCHIVE_APP},{HEALTH_APP})"),
            ))
            .and(header("authorization", bearer.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [{
                "metadata": { "labels": { "app": WAL_ARCHIVE_APP } },
                "status": { "containerStatuses": [{ "name": "receive",
                    "lastState": { "terminated": { "finishedAt": "2026-12-17T11:59:00Z" } } }] },
            }]})))
            .mount(&server)
            .await;
        Mock::given(path("/apis/batch/v1/namespaces/sample/jobs"))
            .and(header("authorization", bearer.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": []})))
            .mount(&server)
            .await;
        let api = ClusterApi {
            client: reqwest::Client::new(),
            base: server.uri(),
            token: "synthetic\n".into(),
        };
        let seen = api.workloads("sample", now()).await.unwrap();
        assert!(seen.receive_restarted && !seen.base_job_failed);
        assert!(api.workloads("another", now()).await.is_err());
    }

    /// Outside a pod, or with an unreadable mount, there is no client.
    #[tokio::test]
    async fn a_pod_identity_needs_the_api_address_a_token_and_a_certificate() {
        let mount = tempfile::tempdir().unwrap();
        let pod =
            |key: &str| (key == "KUBERNETES_SERVICE_HOST").then(|| "cluster.example.test".into());
        assert!(ClusterApi::from_pod(&|_| None, mount.path()).await.is_err());
        assert!(ClusterApi::from_pod(&pod, mount.path()).await.is_err());
        std::fs::write(mount.path().join("token"), "synthetic").unwrap();
        assert!(ClusterApi::from_pod(&pod, mount.path()).await.is_err());
        std::fs::write(
            mount.path().join("ca.crt"),
            "-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        assert!(ClusterApi::from_pod(&pod, mount.path()).await.is_err());
        std::fs::write(mount.path().join("ca.crt"), SAMPLE_CA).unwrap();
        let api = ClusterApi::from_pod(&pod, mount.path()).await.unwrap();
        assert_eq!(api.base, "https://cluster.example.test:443");
        let unreachable = |key: &str| {
            Some(
                if key == "KUBERNETES_SERVICE_PORT" {
                    "1"
                } else {
                    "127.0.0.1"
                }
                .to_owned(),
            )
        };
        let read = super::read_workloads(&unreachable, mount.path(), "sample", now()).await;
        assert!(read.is_err(), "an unanswered cluster is not a healthy one");
    }

    /// A self-signed certificate for `sample.example.test`; its private key
    /// was discarded.
    const SAMPLE_CA: &str = "-----BEGIN CERTIFICATE-----
MIICEzCCAboCCQCYyheMrbhCwjAKBggqhkjOPQQDAjAXMRUwEwYDVQQDDAxleGFt
cGxlLnRlc3QwIBcNMjYxMjIzMTUzNTI5WhgPMjEyNjExMjkxNTM1MjlaMBcxFTAT
BgNVBAMMDGV4YW1wbGUudGVzdDCCAUswggEDBgcqhkjOPQIBMIH3AgEBMCwGByqG
SM49AQECIQD/////AAAAAQAAAAAAAAAAAAAAAP///////////////zBbBCD/////
AAAAAQAAAAAAAAAAAAAAAP///////////////AQgWsY12Ko6k+ez671VdpiGvGUd
BrDMU7D2O848PifSYEsDFQDEnTYIhucEk2pmeOETnSa3gZ9+kARBBGsX0fLhLEJH
+Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT+NC4v4af5uO5+tKfA+eFivOM1drMV7O
y7ZAaDe/UfUCIQD/////AAAAAP//////////vOb6racXnoTzucrC/GMlUQIBAQNC
AASNrP+/cVS9CiwH+rALoQf7te1R2wGDbxLWWAcX9RsiU2VcCq1PIGpTDNIXKoEW
L2f46gnQMdpHnJfo4tmM0m5gMAoGCCqGSM49BAMCA0cAMEQCIH8YLND5GziB5z4+
twMIj8YrQxGzeDA+AxFvAJy2L9ciAiAuxnATii4YBDAKK1H2IWjVaa2hbanrniWK
/PwZ48ELTA==
-----END CERTIFICATE-----
";

    /// Later turns of the loop leave a started slot alone.
    #[tokio::test]
    async fn a_started_check_is_not_started_again() {
        use sqlx::ConnectOptions;
        store::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = dbos::DBOS::new(super::super::config(url.as_str(), "backup-turns"));
            let (checks, mut checked) = tokio::sync::mpsc::unbounded_channel();
            let monitor: Scheduled = dbos
                .register_workflow(MONITOR, move |checked_at: DateTime<Utc>| {
                    let checks = checks.clone();
                    async move {
                        checks.send(checked_at).unwrap();
                        Ok(())
                    }
                })
                .unwrap();
            dbos.launch().await.unwrap();
            let stop = CancellationToken::new();
            let tick = Duration::from_millis(5);
            let running = tokio::spawn(schedule(monitor, tick, stop.clone()));
            let first = checked.recv().await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.cancel();
            running.await.unwrap();
            dbos.shutdown().await;
            assert_ne!(checked.try_recv().ok(), Some(first));
        })
        .await;
    }
}
