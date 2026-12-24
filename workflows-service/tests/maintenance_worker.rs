//! The isolated maintenance worker dispatches repair only after a review reports failed checks.
use std::{os::unix::fs::PermissionsExt as _, process::Stdio, time::Duration};

use dbos::{EngineOnly, EnqueueOptions, DBOS};
use workflows::dbos_engine::{
    self,
    release_maintenance::{Job, APP, RELEASE_QUEUE},
};

#[derive(Debug, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[error("maintenance runner did not complete: {0}")]
struct Failure(String);

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn maintenance_worker_repairs_failed_checks_once_and_replays_the_result() {
    store::test_support::with_native_application_fixture(|_, pg| async move {
        let scratch = tempfile::tempdir().unwrap();
        let log = scratch.path().join("invocations");
        let runner = scratch.path().join("run-maintenance");
        std::fs::write(
            &runner,
            r#"#!/bin/sh
set -eu
input=$(cat)
printf '%s %s\n' "$1" "$input" >> "$TEST_INVOCATIONS"
case "$1 $input" in
  update*26.12.16*) exit 0 ;;
  update*26.12.17*) exit 3 ;;
  update*26.12.18*) kill -KILL $$ ;;
  repair*26.12.19*) exit 2 ;;
esac
case "$1" in
  update) exit 1 ;;
  repair) exit 0 ;;
  *) exit 64 ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o700)).unwrap();

        let options = pg.pool().connect_options();
        let url = sqlx::ConnectOptions::to_url_lossy(options.as_ref());
        let mut config = dbos_engine::config(url.as_str(), "synthetic-maintenance");
        config.app_name = APP.into();
        config.listen_queues = Some(vec!["producer-only".into()]);
        let client = DBOS::new(config);
        client.launch().await.unwrap();
        let mut worker =
            tokio::process::Command::new(env!("CARGO_BIN_EXE_project-maintenance-worker"))
                .current_dir(scratch.path())
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .env("NAVIGATOR_DBOS_HOST", options.get_host())
                .env("NAVIGATOR_DBOS_PORT", options.get_port().to_string())
                .env("NAVIGATOR_DBOS_DATABASE", options.get_database().unwrap())
                .env("NAVIGATOR_DBOS_USER", options.get_username())
                .env("NAVIGATOR_DBOS_PASSWORD", "synthetic")
                .env("NAVIGATOR_DBOS_SSLMODE", "disable")
                .env("NAVIGATOR_RELEASE_TAG", "synthetic-maintenance")
                .env("NAVIGATOR_DBOS_EXECUTOR_ID", "synthetic-maintenance-worker")
                .env("NAVIGATOR_MAINTENANCE_RUNNER", &runner)
                .env("TEST_INVOCATIONS", &log)
                .spawn()
                .unwrap();

        let job = Job {
            project: uuid::Uuid::now_v7(),
            code: "synthetic-project".into(),
            primary: "https://primary.example.test/sample/repo".into(),
            mirror: "https://mirror.example.test/sample/repo".into(),
            base: "a".repeat(40),
            release: "26.12.15".into(),
        };
        let id = job.key("release");
        let enqueue = || {
            client.enqueue_with::<_, (), EngineOnly>(
                "ApplyProjectRelease",
                &job,
                EnqueueOptions {
                    workflow_id: Some(&id),
                    app_name: Some(APP),
                    ..EnqueueOptions::new(RELEASE_QUEUE)
                },
            )
        };
        let result = tokio::time::timeout(Duration::from_secs(30), async {
            for _ in 0..2 {
                enqueue().await?.result().await?;
            }
            Ok::<(), dbos::Error>(())
        })
        .await;
        let mut outcomes = Vec::new();
        for release in ["26.12.16", "26.12.17", "26.12.18", "26.12.19"] {
            let job = Job {
                release: release.into(),
                ..job.clone()
            };
            let id = job.key("release");
            let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                client
                    .enqueue_with::<_, (), Failure>(
                        "ApplyProjectRelease",
                        &job,
                        EnqueueOptions {
                            workflow_id: Some(&id),
                            app_name: Some(APP),
                            ..EnqueueOptions::new(RELEASE_QUEUE)
                        },
                    )
                    .await?
                    .result()
                    .await
            })
            .await;
            outcomes.push((release, outcome));
        }
        let pid = worker.id().unwrap();
        let stopped = tokio::process::Command::new("kill")
            .args(["-INT", &pid.to_string()])
            .status()
            .await
            .unwrap();
        assert!(stopped.success());
        assert!(tokio::time::timeout(Duration::from_secs(15), worker.wait())
            .await
            .unwrap()
            .unwrap()
            .success());
        client.shutdown().await;
        result
            .expect("the maintenance workflow completed before the deadline")
            .unwrap();

        let output = std::fs::read_to_string(log).unwrap();
        let invocations: Vec<_> = output.lines().collect();
        assert_eq!(invocations.len(), 7, "{output}");
        for ((release, outcome), expected) in outcomes.into_iter().zip([
            None,
            Some("update exit 3"),
            Some("update exit signal"),
            Some("repair exit 2"),
        ]) {
            let outcome = outcome.expect("the release concluded before the deadline");
            let failure = outcome.err().map(|error| error.to_string());
            match (failure, expected) {
                (None, None) => {}
                (Some(failure), Some(expected)) => {
                    assert!(failure.contains(expected), "{release}: {failure}");
                }
                (failure, expected) => panic!("{release}: {failure:?}, expected {expected:?}"),
            }
        }
        let update = invocations[0].strip_prefix("update ").unwrap();
        let repair = invocations[1].strip_prefix("repair ").unwrap();
        let update: serde_json::Value = serde_json::from_str(update).unwrap();
        let repair: serde_json::Value = serde_json::from_str(repair).unwrap();
        assert_eq!(update, serde_json::to_value(&job).unwrap());
        assert_eq!(repair["job"], update);
        assert_eq!(repair["diagnostic"], "release checks failed");
    })
    .await;
}
