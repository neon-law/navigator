//! Startup refuses a workflow name registered twice, and a host whose sources
//! are down keeps every loop running and journals why each run stopped.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use dbos::{DurableError, DBOS};
use serde::de::DeserializeOwned;
use sqlx::ConnectOptions;
use store::postgres::PostgresDb;
use uuid::Uuid;

use super::forgejo_membership::tests::UnreachableForge;
use super::schedule_loop_tests::{stub, Quiet};
use super::{
    config, forgejo_backup, iceberg_archive, invoice_debit, invoice_reconciliation, linear_backlog,
    member_contacts, postgres_backup, project_calendar, project_recovery, purchase_activation,
    relationship_graph, workspace_credit_reconciliation, Executor, ScheduleStarter, Schedules,
};

/// One record whose recovery, activation, and calendar work never completes.
struct Outage(Uuid);

#[async_trait::async_trait]
impl project_recovery::RecoverySource for Outage {
    async fn unfinished(&self) -> Result<Vec<Uuid>, project_recovery::RecoveryError> {
        Ok(vec![self.0])
    }
    async fn advance(&self, _: Uuid) -> Result<(), String> {
        Err("synthetic archive outage".into())
    }
}

#[async_trait::async_trait]
impl purchase_activation::ActivationSource for Outage {
    async fn invoiced(&self) -> Result<Vec<Uuid>, purchase_activation::ActivationError> {
        Ok(vec![self.0])
    }
    async fn activate(&self, _: Uuid) -> Result<bool, String> {
        Err("synthetic payment outage".into())
    }
}

/// Every schedule the application and the worker can enable on `pg`.
fn schedules(pg: &PostgresDb, target: Uuid) -> Schedules {
    let slack = Arc::new(crate::CapturingSlackBot::new());
    Schedules {
        daily_time_review: Some(pg.clone()),
        daily_cost_export: billing::gcp_cost_daily::ExportTable::parse(
            "example-project.billing.export",
            concat!("reader@", "example", ".iam.gserviceaccount.com"),
        )
        .ok(),
        linear_backlog: linear_backlog::Context::from_lookup(slack, |key| match key {
            "SLACK_LINEAR_BACKLOG_CHANNEL_ID" => Some("C000FIXTURE".into()),
            "LINEAR_BACKLOG_READ_KEY" => Some("synthetic".into()),
            _ => None,
        })
        .unwrap()
        .map(|context| context.with_endpoint("http://127.0.0.1:1")),
        project_recovery: Some(project_recovery::Context::new(Arc::new(Outage(target)))),
        assistant_chat_purge: Some(pg.clone()),
        forgejo_membership: Some(Arc::new(UnreachableForge { listed: true })),
        project_calendar: Some(Arc::new(project_calendar::tests::Candidates(
            Some(target),
            project_calendar::SnapshotSync::default(),
        ))),
        member_contacts: Some(member_contacts::Context {
            pg: pg.clone(),
            books: Arc::new(cloud::contacts::FakeContactBooks::default()),
        }),
        purchase_activation: Some(purchase_activation::Context::new(Arc::new(Outage(target)))),
        relationship_graph: Some(relationship_graph::Context::new(Arc::new(
            relationship_graph::tests::Script::default(),
        ))),
        stripe_invoice_reconciliation: Some(Arc::new(
            invoice_reconciliation::tests::Listed::default(),
        )),
        invoice_debit: Some(Arc::new(invoice_debit::tests::Script::default())),
        workspace_credit_reconciliation: Some(workspace_credit_reconciliation::Context::new(
            Arc::new(Quiet),
            Arc::new(crate::CapturingNotifier::new()),
        )),
        ..Schedules::default()
    }
}

/// The archive and backup workflows the application registers for itself.
fn archives(dbos: &DBOS, pg: &PostgresDb) -> dbos::Result<Vec<ScheduleStarter>> {
    let slack = Arc::new(crate::CapturingSlackBot::new());
    let setting = |key: &str| match key {
        "NAVIGATOR_DBOS_FORGEJO_BACKUP_ENABLED" => Some("true".to_owned()),
        "NAVIGATOR_POSTGRES_ARCHIVE" => Some("navigator-postgres-pg18".to_owned()),
        _ => Some("synthetic".to_owned()),
    };
    let forgejo =
        forgejo_backup::Context::from_lookup(pg.clone(), slack.clone(), true, |key| match key {
            "NAVIGATOR_FORGEJO_NON_PROJECT_REPOSITORIES" => None,
            _ => setting(key),
        });
    let postgres = postgres_backup::Context::from_lookup(pg.clone(), slack.clone(), true, setting);
    Ok(vec![
        iceberg_archive::register(
            dbos,
            iceberg_archive::Context::new(
                pg.clone(),
                "staging",
                "26.12.13".into(),
                slack,
                "synthetic-ops".into(),
            ),
        )?,
        forgejo_backup::register(dbos, forgejo.unwrap().unwrap())?,
        postgres_backup::register(dbos, postgres.unwrap().unwrap())?,
    ])
}

#[tokio::test]
async fn startup_refuses_a_workflow_name_that_is_already_registered() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        for taken in [
            "ProjectRecovery",
            "ForgejoMembership",
            "ProjectCalendarMembership",
            "ProjectCalendarEventBackup",
            "AttorneyBookingAvailability",
            "ProjectCalendarSnapshot",
            "MemberContacts",
            "PurchaseActivation",
            "RelationshipGraph",
            "WorkspaceCreditReconciliation",
            "StripeInvoiceReconciliation",
            "AssistantChatPurge",
            "DailyTimeReview",
            "GcpDailyCost",
            "IcebergArchiveCapture",
            "IcebergArchiveSlack",
            "IcebergArchiveFreshness",
            "ForgejoRepositoryBackup",
            "ForgejoRepositoryBackupMonitor",
            "PostgresBackupMonitor",
        ] {
            let dbos = DBOS::new(config("postgres://example.invalid/navigator", "duplicate"));
            stub::<(), (), dbos::EngineOnly>(&dbos, taken);
            let refused = Executor::launch_on(
                dbos,
                Arc::new(crate::CapturingNotifier::new()),
                schedules(&pg, Uuid::nil()),
                Box::new(|dbos| archives(dbos, &pg)),
            )
            .await
            .err()
            .expect(taken);
            assert_eq!(
                refused.to_string(),
                format!("a workflow is already registered as {taken}")
            );
        }
    })
    .await;
}

async fn outcome<R, E>(dbos: &DBOS, id: &str) -> dbos::Result<R, E>
where
    R: serde::Serialize + DeserializeOwned + Send + 'static,
    E: DurableError,
{
    super::schedule_loop_tests::started(dbos, id).await;
    dbos.retrieve_workflow(id).unwrap().result().await
}

#[tokio::test]
async fn a_host_whose_sources_are_down_journals_why_each_run_stopped() {
    store::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let url = pg.pool().connect_options().to_url_lossy();
        let target = Uuid::now_v7();
        let logs = crate::test_logs::capture();
        let now = Utc::now();
        let executor = Executor::launch_on(
            DBOS::new(config(url.as_str(), "outage")),
            Arc::new(crate::CapturingNotifier::new()),
            Schedules {
                daily_cost_export: None,
                ..schedules(&pg, target)
            },
            Box::new(|dbos| {
                let mut loops = archives(dbos, &pg)?;
                loops.push(Box::new(|_| {
                    tokio::spawn(async { panic!("synthetic loop") })
                }));
                Ok(loops)
            }),
        )
        .await
        .unwrap();
        let recovery = project_recovery::workflow_id(project_recovery::slot(now));
        let activation = purchase_activation::workflow_id(purchase_activation::slot(now));
        tokio::time::timeout(Duration::from_secs(60), async {
            let report: project_recovery::RecoveryReport =
                outcome::<_, project_recovery::RecoveryError>(&executor.dbos, &recovery)
                    .await
                    .unwrap();
            assert_eq!(
                report.stalled,
                [(target, "synthetic archive outage".to_owned())]
            );
            let report: purchase_activation::ActivationReport =
                outcome::<_, purchase_activation::ActivationError>(&executor.dbos, &activation)
                    .await
                    .unwrap();
            assert_eq!(
                report.stopped,
                [(target, "synthetic payment outage".to_owned())]
            );
            // The daily capture waits in a queue, so it can begin after the monitors.
            let day = forgejo_backup::slot(now).timestamp();
            let id = format!("ForgejoRepositoryBackup:staging:{day}");
            assert!(
                outcome::<(), forgejo_backup::BackupError>(&executor.dbos, &id)
                    .await
                    .is_err(),
                "a capture that cannot reach its archive ends with an error"
            );
            for family in ["IcebergArchiveFreshness", "ForgejoRepositoryBackupMonitor"] {
                let hour = now.timestamp().div_euclid(3600) * 3600;
                let id = format!("{family}:staging:{hour}");
                super::schedule_loop_tests::started(&executor.dbos, &id).await;
            }
        })
        .await
        .unwrap();
        executor.shutdown().await;
        assert!(logs.text().contains("DBOS schedule stopped abnormally"));
    })
    .await;
}
