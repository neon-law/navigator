//! Nightly sync of each Firm's Forgejo teams: the owners team with its
//! active Admins, and the Project team with its active members on the Firm's
//! approved email domain.
use std::sync::Arc;

use chrono::{NaiveTime, Utc};
use dbos::DBOS;
use serde::{Deserialize, Serialize};
use store::firms::forgejo_membership::FirmSync;
use uuid::Uuid;

const WORKFLOW: &str = "ForgejoMembership";
pub const ENABLED_ENV: &str = "NAVIGATOR_DBOS_FORGEJO_MEMBERSHIP_ENABLED";

#[async_trait::async_trait]
pub trait Source: Send + Sync {
    async fn firms(&self) -> anyhow::Result<Vec<Uuid>>;
    async fn sync(&self, firm: Uuid) -> anyhow::Result<FirmSync>;
}

/// Whether this schedule is enabled. Only literal `true` opts in.
///
/// # Errors
/// [`super::SettingsError::Invalid`] for any other value.
pub fn enabled(lookup: impl Fn(&str) -> Option<String>) -> Result<bool, super::SettingsError> {
    super::flag_enabled(ENABLED_ENV, lookup(ENABLED_ENV).as_deref())
}

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
#[error("Forgejo membership sync failed")]
struct Failure;

type Report = Vec<(Uuid, FirmSync)>;
type Workflow = dbos::WorkflowRef<(), Report, Failure>;

fn register_workflow(dbos: &DBOS, source: Arc<dyn Source>) -> dbos::Result<Workflow> {
    dbos.register_workflow(WORKFLOW, move |()| {
        let source = source.clone();
        async move {
            let inventory = source.clone();
            let firms = dbos::step("firms", move || {
                let inventory = inventory.clone();
                async move {
                    inventory
                        .firms()
                        .await
                        .map_err(|_| dbos::Error::Application(Failure))
                }
            })
            .await?;
            let mut report = Vec::new();
            let mut failed = false;
            for firm in firms {
                let source = source.clone();
                let synced = dbos::step(&format!("sync-{firm}"), move || {
                    let source = source.clone();
                    async move {
                        source.sync(firm).await.map_err(|error| {
                            tracing::warn!(%firm, error = %error, "Forgejo membership sync failed");
                            dbos::Error::Application(Failure)
                        })
                    }
                })
                .await;
                if let Ok(synced) = synced {
                    tracing::info!(
                        %firm,
                        added = synced.owners.added.len(),
                        removed = synced.owners.removed.len(),
                        unmatched = synced.owners.unmatched,
                        "Forgejo owners synced"
                    );
                    if let Some(members) = &synced.members {
                        tracing::info!(
                            %firm,
                            added = members.added.len(),
                            removed = members.removed.len(),
                            unmatched = members.unmatched,
                            "Forgejo Project team synced"
                        );
                    }
                    report.push((firm, synced));
                } else {
                    failed = true;
                }
            }
            if failed {
                return Err(dbos::Error::Application(Failure));
            }
            Ok(report)
        }
    })
}

pub(super) fn register(
    dbos: &DBOS,
    source: Arc<dyn Source>,
) -> dbos::Result<super::ScheduleStarter> {
    Ok(starter(register_workflow(dbos, source)?, Utc::now))
}

/// Sync every Firm once a night at 09:00 UTC.
fn starter(
    workflow: Workflow,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
) -> super::ScheduleStarter {
    Box::new(move |stop| {
        tokio::spawn(super::daily::run(
            WORKFLOW,
            NaiveTime::from_hms_opt(9, 0, 0).unwrap_or(NaiveTime::MIN),
            super::daily::LateStart::CatchUp,
            clock,
            stop,
            move |slot| {
                let workflow = workflow.clone();
                async move {
                    let id = format!("{WORKFLOW}-{}", slot.date_naive());
                    workflow
                        .start_with(
                            (),
                            dbos::StartOptions {
                                workflow_id: Some(&id),
                                ..Default::default()
                            },
                        )
                        .await
                        .map(|_| ())
                }
            },
        ))
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::{enabled, register_workflow, FirmSync, Source};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use store::firms::forgejo_membership::TeamSync;
    use uuid::Uuid;

    struct SyntheticSource {
        firm: Uuid,
        members: Option<TeamSync>,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Source for SyntheticSource {
        async fn firms(&self) -> anyhow::Result<Vec<Uuid>> {
            Ok(vec![self.firm])
        }

        async fn sync(&self, firm: Uuid) -> anyhow::Result<FirmSync> {
            assert_eq!(firm, self.firm);
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(FirmSync {
                owners: TeamSync {
                    added: vec!["ada".into()],
                    ..TeamSync::default()
                },
                members: self.members.clone(),
            })
        }
    }

    #[test]
    fn only_literal_true_enables_the_sync() {
        let with = |value: &'static str| move |_: &str| Some(value.to_string());
        assert!(!enabled(|_| None).unwrap());
        assert!(!enabled(with("false")).unwrap());
        assert!(enabled(with("true")).unwrap());
        assert!(enabled(with("yes")).is_err());
    }

    #[tokio::test]
    async fn retrying_a_night_does_not_sync_a_firm_twice() {
        use sqlx::ConnectOptions;

        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = dbos::DBOS::new(super::super::config(
                url.as_str(),
                "forgejo-membership-test",
            ));
            let firm = Uuid::new_v4();
            let source = Arc::new(SyntheticSource {
                firm,
                members: Some(TeamSync {
                    added: vec!["bob".into()],
                    ..TeamSync::default()
                }),
                calls: AtomicUsize::new(0),
            });
            let workflow = register_workflow(&dbos, source.clone()).unwrap();
            dbos.launch().await.unwrap();
            let logs = crate::test_logs::capture();
            let id = format!("test-forgejo-owners-{firm}");
            for _ in 0..2 {
                let report = workflow
                    .run_with(
                        (),
                        dbos::RunOptions {
                            workflow_id: Some(&id),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(report.len(), 1);
                assert_eq!(report[0].1.owners.added, ["ada"]);
                assert_eq!(report[0].1.members.as_ref().unwrap().added, ["bob"]);
            }
            dbos.shutdown().await;
            assert_eq!(source.calls.load(Ordering::SeqCst), 1);
            assert!(logs.text().contains("Forgejo Project team synced"));
        })
        .await;
    }

    /// A forge that refuses every sync, and may refuse to list its Firms.
    pub(in crate::dbos_engine) struct UnreachableForge {
        pub(in crate::dbos_engine) listed: bool,
    }

    #[async_trait::async_trait]
    impl Source for UnreachableForge {
        async fn firms(&self) -> anyhow::Result<Vec<Uuid>> {
            anyhow::ensure!(self.listed, "synthetic outage");
            Ok(vec![Uuid::new_v4(), Uuid::new_v4()])
        }

        async fn sync(&self, _firm: Uuid) -> anyhow::Result<FirmSync> {
            anyhow::bail!("synthetic Forgejo outage")
        }
    }

    #[tokio::test]
    async fn a_firm_that_cannot_sync_fails_the_night_after_trying_every_firm() {
        use sqlx::ConnectOptions;

        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = dbos::DBOS::new(super::super::config(
                url.as_str(),
                "forgejo-membership-down",
            ));
            let workflow =
                register_workflow(&dbos, Arc::new(UnreachableForge { listed: true })).unwrap();
            dbos.launch().await.unwrap();
            assert!(workflow
                .run_with((), dbos::RunOptions::default())
                .await
                .is_err());
            dbos.shutdown().await;

            let dbos = dbos::DBOS::new(super::super::config(
                url.as_str(),
                "forgejo-membership-stop",
            ));
            let starter =
                super::register(&dbos, Arc::new(UnreachableForge { listed: true })).unwrap();
            dbos.launch().await.unwrap();
            let stop = dbos::CancellationToken::new();
            stop.cancel();
            starter(stop).await.unwrap();
            dbos.shutdown().await;
        })
        .await;
    }

    /// A Firm without a Project team still syncs its owners, once per night.
    #[tokio::test]
    async fn the_night_loop_syncs_owners_for_a_firm_without_a_project_team() {
        use chrono::TimeZone;
        use sqlx::ConnectOptions;

        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = dbos::DBOS::new(super::super::config(url.as_str(), "forgejo-night"));
            let firm = Uuid::new_v4();
            let source = Arc::new(SyntheticSource {
                firm,
                members: None,
                calls: AtomicUsize::new(0),
            });
            let workflow = register_workflow(&dbos, source.clone()).unwrap();
            dbos.launch().await.unwrap();
            let logs = crate::test_logs::capture();
            let morning = chrono::Utc
                .with_ymd_and_hms(2026, 12, 18, 10, 0, 0)
                .unwrap();
            let stop = dbos::CancellationToken::new();
            let night = super::starter(workflow, move || morning)(stop.clone());
            let id = "ForgejoMembership-2026-12-18";
            super::super::schedule_loop_tests::started(&dbos, id).await;
            let report: super::Report = dbos
                .retrieve_workflow::<_, super::Failure>(id)
                .unwrap()
                .result()
                .await
                .unwrap();
            assert_eq!(report[0].0, firm);
            assert!(report[0].1.members.is_none());
            stop.cancel();
            night.await.unwrap();
            dbos.shutdown().await;
            assert_eq!(source.calls.load(Ordering::SeqCst), 1);
            let logs = logs.text();
            assert!(logs.contains("Forgejo owners synced"), "{logs}");
            assert!(!logs.contains("Forgejo Project team synced"), "{logs}");
        })
        .await;
    }

    #[tokio::test]
    async fn a_night_without_a_firm_inventory_fails() {
        use sqlx::ConnectOptions;

        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = dbos::DBOS::new(super::super::config(url.as_str(), "forgejo-no-firms"));
            let workflow =
                register_workflow(&dbos, Arc::new(UnreachableForge { listed: false })).unwrap();
            dbos.launch().await.unwrap();
            assert!(workflow
                .run_with((), dbos::RunOptions::default())
                .await
                .is_err());
            dbos.shutdown().await;
        })
        .await;
    }
}
