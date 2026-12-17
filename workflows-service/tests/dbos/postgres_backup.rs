//! The backup monitor's scheduled run on the real PostgreSQL/DBOS boundary.
use std::sync::Arc;

use workflows::{
    dbos_engine::{self, postgres_backup},
    notify::OPS_CHANNEL_ENV,
    CapturingSlackBot, SlackBot,
};

use crate::support::{database, APP_VERSION, DEADLINE};

/// Outside a cluster the Kubernetes API is unreachable, so the first
/// scheduled check posts that the backup workloads could not be read.
#[tokio::test]
async fn a_scheduled_check_posts_what_it_could_not_read_to_ops() {
    let db = database().await.expect("owned disposable database");
    assert!(std::env::var_os("KUBERNETES_SERVICE_HOST").is_none());
    let bot = CapturingSlackBot::new();
    let slack: Arc<dyn SlackBot> = Arc::new(bot.clone());
    let context = postgres_backup::Context::from_lookup(db.store(), slack, true, |key| {
        match key {
            postgres_backup::ARCHIVE_ENV => Some("navigator-postgres-pg18"),
            postgres_backup::NAMESPACE_ENV => Some("navigator"),
            OPS_CHANNEL_ENV => Some("synthetic-ops"),
            _ => None,
        }
        .map(str::to_owned)
    })
    .unwrap()
    .expect("the monitor is configured");
    let executor = dbos::DBOS::new(dbos_engine::config(&db.url, APP_VERSION));
    let start = postgres_backup::register(&executor, context).unwrap();
    executor.launch().await.unwrap();
    let stop = dbos::CancellationToken::new();
    let task = start(stop.clone());
    tokio::time::timeout(DEADLINE, async {
        while bot.posted_messages().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the scheduled check posts");
    stop.cancel();
    task.await.unwrap();
    executor.shutdown().await;
    let messages = bot.posted_messages();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].0, "synthetic-ops");
    assert!(
        messages[0]
            .1
            .contains("the backup workloads could not be read"),
        "{}",
        messages[0].1
    );
}
