//! Repairs Project Calendar membership from current assignments. A time slot
//! deduplicates submissions, while each attempt reads current authority under
//! the store's calendar write lock.

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use chrono::{DateTime, Utc};
use dbos::{
    sysdb::types::{WorkflowFilter, WorkflowState},
    WorkflowRef, DBOS,
};
use serde::{Deserialize, Serialize};
use store::project_calendar::ParticipantSync;
use uuid::Uuid;

const WORKFLOW: &str = "ProjectCalendarMembership";
const BACKUP: &str = "ProjectCalendarEventBackup";
const BOOKING: &str = "AttorneyBookingAvailability";
const SNAPSHOT: &str = "ProjectCalendarSnapshot";
/// How long a lawyer's sync request waits for its run before answering.
const SYNC_WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
enum Targets {
    Projects,
    Attorneys,
    Firms,
}

impl Targets {
    async fn list(self, source: &dyn Source) -> Result<Vec<Uuid>, SyncError> {
        match self {
            Self::Projects => source.candidates().await,
            Self::Attorneys => source.booking_candidates().await,
            Self::Firms => source.firms().await,
        }
    }
}

struct Cadence {
    period_seconds: i64,
    offset_seconds: i64,
}

const MEMBERSHIP_CADENCE: Cadence = Cadence {
    period_seconds: 6 * 3600,
    offset_seconds: 2 * 3600 + 22 * 60,
};
const BACKUP_CADENCE: Cadence = Cadence {
    period_seconds: 3600,
    offset_seconds: 0,
};

impl Cadence {
    /// The current UTC slot and the instant at which the next slot starts.
    fn slot(&self, now: DateTime<Utc>) -> (i64, DateTime<Utc>) {
        let index = (now.timestamp() - self.offset_seconds).div_euclid(self.period_seconds);
        let next = (index + 1) * self.period_seconds + self.offset_seconds;
        (index, DateTime::from_timestamp(next, 0).unwrap_or(now))
    }
}

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
#[error("{phase}: {status:?} (participant {person_id:?}, attempts {attempts})")]
pub struct SyncError {
    pub phase: String,
    pub status: Option<u16>,
    pub person_id: Option<Uuid>,
    pub attempts: u8,
}

#[async_trait::async_trait]
pub trait Source: Send + Sync {
    async fn candidates(&self) -> Result<Vec<Uuid>, SyncError>;
    async fn booking_candidates(&self) -> Result<Vec<Uuid>, SyncError>;
    async fn backup(&self, project_id: Uuid) -> Result<u64, SyncError>;
    async fn sync(&self, project_id: Uuid) -> Result<Vec<ParticipantSync>, SyncError>;
    async fn sync_booking(&self, person_id: Uuid) -> Result<u64, SyncError>;
    /// Firms whose matter calendars are read into snapshots.
    async fn firms(&self) -> Result<Vec<Uuid>, SyncError>;
    /// Read every matter calendar of one Firm into its snapshot.
    async fn snapshot(&self, firm_id: Uuid) -> Result<SnapshotReport, SyncError>;
    /// Where the registered snapshot workflow is kept for a lawyer's own request.
    fn snapshot_sync(&self) -> SnapshotSync;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotReport {
    pub synced: usize,
    pub failed: usize,
}

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Starts a Firm's calendar snapshot on request, through the workflow the hourly schedule runs.
#[derive(Clone, Default)]
pub struct SnapshotSync(Arc<OnceLock<WorkflowRef<Uuid, SnapshotReport, SyncError>>>);

impl SnapshotSync {
    /// Start a run and wait briefly for it. Requests within one minute share a run. `None` means it is still running.
    ///
    /// # Errors
    /// The workflow is not registered, cannot be started, or fails.
    pub async fn request(
        &self,
        firm_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<SnapshotReport>, String> {
        let workflow = self.0.get().ok_or("calendar sync is not running here")?;
        let id = format!(
            "{SNAPSHOT}:{firm_id}:manual:{}",
            now.timestamp().div_euclid(60)
        );
        let run = workflow
            .start_with(
                firm_id,
                dbos::StartOptions {
                    workflow_id: Some(&id),
                    ..Default::default()
                },
            )
            .await
            .map_err(message)?;
        tokio::time::timeout(SYNC_WAIT, run.result())
            .await
            .ok()
            .transpose()
            .map_err(message)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SyncReport {
    pub participants: Vec<ParticipantSync>,
    pub attempts: u8,
}

pub type Workflow = WorkflowRef<Uuid, SyncReport, SyncError>;

/// Read-only history of the periodic Project Calendar membership workflow.
#[derive(Clone)]
pub struct MembershipHistory(DBOS);

#[derive(Debug, Serialize)]
pub struct MembershipRun {
    state: WorkflowState,
    updated_at: Option<DateTime<Utc>>,
    participant_access: Option<String>,
}

impl MembershipHistory {
    #[must_use]
    pub fn new(runtime: &DBOS) -> Self {
        Self(runtime.clone())
    }

    /// Read the newest periodic run for an already authorized Project and
    /// return only the requested Person's outcome from its roster.
    ///
    /// # Errors
    /// Returns a journal error if the workflow history cannot be read.
    pub async fn latest(
        &self,
        project_id: Uuid,
        person_id: Uuid,
    ) -> dbos::Result<Option<MembershipRun>> {
        let prefix = format!("{WORKFLOW}:{project_id}:");
        let mut rows = self
            .0
            .list_workflows(&WorkflowFilter {
                workflow_id_prefixes: vec![&prefix],
                names: vec![WORKFLOW],
                limit: Some(1),
                sort_desc: true,
                load_input: false,
                load_output: true,
                ..Default::default()
            })
            .await?;
        Ok(rows.pop().map(|row| MembershipRun {
            state: row.status,
            updated_at: DateTime::from_timestamp_millis(row.updated_at.as_epoch_ms()),
            participant_access: row
                .output
                .as_deref()
                .and_then(|output| serde_json::from_str::<SyncReport>(output).ok())
                .and_then(|report| {
                    report
                        .participants
                        .into_iter()
                        .find(|result| result.person_id == person_id)
                })
                .map(|result| result.access),
        }))
    }
}

pub fn register(dbos: &DBOS, source: Arc<dyn Source>) -> dbos::Result<Workflow> {
    dbos.register_workflow(WORKFLOW, move |project_id| {
        let source = source.clone();
        async move {
            let mut attempt = 1_u8;
            loop {
                let source = source.clone();
                let result = dbos::step(&format!("sync-current-membership-{attempt}"), move || {
                    let source = source.clone();
                    async move { dbos::Result::<_, SyncError>::Ok(source.sync(project_id).await) }
                })
                .await?;
                match result {
                    Ok(participants) => {
                        return Ok(SyncReport {
                            participants,
                            attempts: attempt,
                        });
                    }
                    Err(mut error) => {
                        error.attempts = attempt;
                        let transient = error.status.is_none_or(|status| {
                            matches!(status, 408 | 409 | 412 | 429 | 500..=599)
                        });
                        if !transient || attempt == 3 {
                            return Err(dbos::Error::Application(error));
                        }
                        dbos::sleep::<SyncError>(Duration::from_secs(15 * u64::from(attempt)))
                            .await?;
                        attempt += 1;
                    }
                }
            }
        }
    })
}

pub(super) fn register_schedule(
    dbos: &DBOS,
    source: Arc<dyn Source>,
) -> dbos::Result<super::ScheduleStarter> {
    let workflow = register(dbos, source.clone())?;
    let archives = source.clone();
    let backup = dbos.register_workflow(BACKUP, move |project_id: Uuid| {
        let source = archives.clone();
        async move {
            dbos::step_with(
                "save-event-revisions",
                dbos::StepOptions {
                    max_attempts: 3,
                    ..Default::default()
                },
                move || {
                    let source = source.clone();
                    async move {
                        source
                            .backup(project_id)
                            .await
                            .map_err(dbos::Error::Application)
                    }
                },
            )
            .await
        }
    })?;
    let booking_source = source.clone();
    let booking = dbos.register_workflow(BOOKING, move |person_id: Uuid| {
        let source = booking_source.clone();
        async move {
            dbos::step_with(
                "reconcile-booking-availability",
                dbos::StepOptions {
                    max_attempts: 3,
                    ..Default::default()
                },
                move || {
                    let source = source.clone();
                    async move {
                        source
                            .sync_booking(person_id)
                            .await
                            .map_err(dbos::Error::Application)
                    }
                },
            )
            .await
        }
    })?;
    let snapshot_source = source.clone();
    let snapshot = dbos.register_workflow(SNAPSHOT, move |firm_id: Uuid| {
        let source = snapshot_source.clone();
        async move {
            dbos::step_with(
                "save-calendar-court-dates",
                dbos::StepOptions {
                    max_attempts: 3,
                    ..Default::default()
                },
                move || {
                    let source = source.clone();
                    async move {
                        source
                            .snapshot(firm_id)
                            .await
                            .map_err(dbos::Error::Application)
                    }
                },
            )
            .await
        }
    })?;
    // A second registration on one source keeps the first; DBOS already refuses the duplicate name.
    let _ = source.snapshot_sync().0.set(snapshot.clone());
    Ok(Box::new(move |stop| {
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = stop.cancelled() => {}
                () = schedule(&workflow, &source, MEMBERSHIP_CADENCE, Targets::Projects) => {}
                () = schedule(&backup, &source, BACKUP_CADENCE, Targets::Projects) => {}
                () = schedule(&booking, &source, BACKUP_CADENCE, Targets::Attorneys) => {}
                () = schedule(&snapshot, &source, BACKUP_CADENCE, Targets::Firms) => {}
            }
        })
    }))
}

async fn schedule<R>(
    workflow: &WorkflowRef<Uuid, R, SyncError>,
    source: &Arc<dyn Source>,
    cadence: Cadence,
    targets: Targets,
) where
    R: Serialize + serde::de::DeserializeOwned + Send + 'static,
{
    loop {
        let (slot, next) = cadence.slot(Utc::now());
        let mut submitted = true;
        match targets.list(source.as_ref()).await {
            Ok(candidates) => {
                for target in candidates {
                    let id = format!("{}:{target}:{slot}", workflow.name());
                    if let Err(error) = workflow
                        .start_with(
                            target,
                            dbos::StartOptions {
                                workflow_id: Some(&id),
                                ..Default::default()
                            },
                        )
                        .await
                    {
                        tracing::warn!(workflow_id = id, %error, "Calendar workflow submission failed");
                        submitted = false;
                    }
                }
            }
            Err(error) => {
                tracing::warn!(workflow = workflow.name(), %error, "Calendar candidates unavailable");
                submitted = false;
            }
        }
        let until_next = (next - Utc::now()).to_std().unwrap_or(Duration::ZERO);
        let wait = if submitted {
            until_next
        } else {
            until_next.min(Duration::from_mins(1))
        };
        tokio::time::sleep(wait).await;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::{BACKUP_CADENCE, MEMBERSHIP_CADENCE};
    use chrono::{DateTime, TimeDelta};

    #[tokio::test]
    async fn membership_audit_reads_one_project_and_participant_from_the_journal() {
        use super::*;
        use dbos::sysdb::types::WorkflowState;
        use sqlx::ConnectOptions;

        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = DBOS::new(super::super::config(
                url.as_str(),
                "calendar-membership-test",
            ));
            let person = Uuid::now_v7();
            let other_person = Uuid::now_v7();
            let project = Uuid::now_v7();
            let other_project = Uuid::now_v7();
            let workflow = dbos
                .register_workflow(WORKFLOW, move |target: Uuid| async move {
                    let access = if target == project {
                        "verified"
                    } else {
                        "excluded"
                    };
                    Ok::<_, dbos::Error<SyncError>>(SyncReport {
                        participants: vec![
                            ParticipantSync {
                                person_id: person,
                                access: access.into(),
                            },
                            ParticipantSync {
                                person_id: other_person,
                                access: "project_role_mismatch".into(),
                            },
                        ],
                        attempts: 1,
                    })
                })
                .unwrap();
            dbos.launch().await.unwrap();
            let history = MembershipHistory::new(&dbos);
            assert!(history.latest(project, person).await.unwrap().is_none());
            for target in [project, other_project] {
                let id = format!("{WORKFLOW}:{target}:1");
                workflow
                    .run_with(
                        target,
                        dbos::RunOptions {
                            workflow_id: Some(&id),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
            }
            let recorded = history.latest(project, person).await.unwrap().unwrap();
            assert_eq!(recorded.state, WorkflowState::Success);
            assert_eq!(recorded.participant_access.as_deref(), Some("verified"));
            let absent = history
                .latest(project, Uuid::now_v7())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(absent.state, WorkflowState::Success);
            assert_eq!(absent.participant_access, None);
            dbos.shutdown().await;
        })
        .await;
    }

    #[test]
    fn membership_changes_slot_at_each_requested_utc_minute() {
        for time in [
            "2026-11-23T02:22:00Z",
            "2026-11-23T08:22:00Z",
            "2026-11-23T14:22:00Z",
            "2026-11-23T20:22:00Z",
            "2026-11-24T02:22:00Z",
        ] {
            let boundary = DateTime::parse_from_rfc3339(time).unwrap().to_utc();
            let earlier = boundary - TimeDelta::milliseconds(1);
            let (old_id, next) = MEMBERSHIP_CADENCE.slot(earlier);
            assert_eq!(next, boundary);
            let (new_id, next) = MEMBERSHIP_CADENCE.slot(boundary);
            assert_ne!(old_id, new_id);
            assert_eq!(next, boundary + TimeDelta::hours(6));
            assert_eq!(
                MEMBERSHIP_CADENCE.slot(next - TimeDelta::seconds(1)).0,
                new_id
            );
            assert_eq!(BACKUP_CADENCE.slot(earlier), BACKUP_CADENCE.slot(boundary));
            assert_eq!(BACKUP_CADENCE.slot(boundary).0, boundary.timestamp() / 3600);
        }
    }

    /// `None` cannot list candidates; `Some` names one target of each kind. The snapshot workflow is kept as the
    /// application keeps it.
    pub(in crate::dbos_engine) struct Candidates(
        pub(in crate::dbos_engine) Option<uuid::Uuid>,
        pub(in crate::dbos_engine) super::SnapshotSync,
    );

    #[async_trait::async_trait]
    impl super::Source for Candidates {
        async fn candidates(&self) -> Result<Vec<uuid::Uuid>, super::SyncError> {
            self.0.map(|target| vec![target]).ok_or(super::SyncError {
                phase: "candidates".into(),
                status: Some(503),
                person_id: None,
                attempts: 1,
            })
        }
        async fn booking_candidates(&self) -> Result<Vec<uuid::Uuid>, super::SyncError> {
            self.candidates().await
        }
        async fn backup(&self, _: uuid::Uuid) -> Result<u64, super::SyncError> {
            Ok(0)
        }
        async fn sync(
            &self,
            _: uuid::Uuid,
        ) -> Result<Vec<super::ParticipantSync>, super::SyncError> {
            Ok(Vec::new())
        }
        async fn sync_booking(&self, _: uuid::Uuid) -> Result<u64, super::SyncError> {
            Ok(0)
        }
        async fn firms(&self) -> Result<Vec<uuid::Uuid>, super::SyncError> {
            self.candidates().await
        }
        async fn snapshot(
            &self,
            firm: uuid::Uuid,
        ) -> Result<super::SnapshotReport, super::SyncError> {
            if firm.is_nil() {
                return Err(super::SyncError {
                    phase: "reading a synthetic calendar".into(),
                    status: None,
                    person_id: None,
                    attempts: 0,
                });
            }
            Ok(super::SnapshotReport {
                synced: 1,
                failed: 0,
            })
        }
        fn snapshot_sync(&self) -> super::SnapshotSync {
            self.1.clone()
        }
    }

    #[tokio::test]
    async fn a_requested_sync_runs_the_registered_workflow_once_a_minute() {
        use sqlx::ConnectOptions;

        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let sync = super::SnapshotSync::default();
            let (firm, now) = (uuid::Uuid::now_v7(), chrono::Utc::now());
            assert!(sync.request(firm, now).await.is_err());
            let dbos = dbos::DBOS::new(super::super::config(url.as_str(), "calendar-requested"));
            drop(
                super::register_schedule(
                    &dbos,
                    std::sync::Arc::new(Candidates(None, sync.clone())),
                )
                .unwrap(),
            );
            dbos.launch().await.unwrap();
            let expected = super::SnapshotReport {
                synced: 1,
                failed: 0,
            };
            for _ in 0..2 {
                assert_eq!(
                    sync.request(firm, now).await.unwrap(),
                    Some(expected.clone())
                );
            }
            assert!(sync.request(uuid::Uuid::nil(), now).await.is_err());
            dbos.shutdown().await;
        })
        .await;
    }

    #[tokio::test]
    async fn an_unread_or_refused_candidate_list_keeps_the_calendar_loop_waiting() {
        for target in [None, Some(uuid::Uuid::now_v7())] {
            let source = Candidates(target, super::SnapshotSync::default());
            let dbos = dbos::DBOS::new(super::super::config(
                "postgres://example.invalid/navigator",
                "calendar-refused",
            ));
            let start = super::register_schedule(&dbos, std::sync::Arc::new(source)).unwrap();
            let stop = dbos::CancellationToken::new();
            let task = start(stop.clone());
            for _ in 0..200 {
                tokio::task::yield_now().await;
            }
            assert!(!task.is_finished());
            stop.cancel();
            tokio::time::timeout(std::time::Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap();
        }
    }

    /// Each candidate gets one membership, backup, and booking run for the
    /// current slot, and the loops then sleep until the next one.
    #[tokio::test]
    async fn every_candidate_is_submitted_once_for_the_current_slot() {
        use sqlx::ConnectOptions;

        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = dbos::DBOS::new(super::super::config(url.as_str(), "calendar-slots"));
            let target = uuid::Uuid::now_v7();
            let start = super::register_schedule(
                &dbos,
                std::sync::Arc::new(Candidates(Some(target), super::SnapshotSync::default())),
            )
            .unwrap();
            dbos.launch().await.unwrap();
            let now = chrono::Utc::now();
            let stop = dbos::CancellationToken::new();
            let task = start(stop.clone());
            let (six_hours, _) = MEMBERSHIP_CADENCE.slot(now);
            let (hour, _) = BACKUP_CADENCE.slot(now);
            let run = |workflow, slot| format!("{workflow}:{target}:{slot}");
            let membership = run(super::WORKFLOW, six_hours);
            let saved = [super::BACKUP, super::BOOKING].map(|workflow| run(workflow, hour));
            let snapshot = run(super::SNAPSHOT, hour);
            for id in saved.iter().chain([&membership, &snapshot]) {
                super::super::schedule_loop_tests::started(&dbos, id).await;
            }
            let report: super::SyncReport = dbos
                .retrieve_workflow::<_, super::SyncError>(&membership)
                .unwrap()
                .result()
                .await
                .unwrap();
            assert!(report.participants.is_empty());
            for id in saved {
                let count = dbos
                    .retrieve_workflow::<u64, super::SyncError>(&id)
                    .unwrap();
                assert_eq!(count.result().await.unwrap(), 0, "{id}");
            }
            assert!(!task.is_finished());
            stop.cancel();
            task.await.unwrap();
            dbos.shutdown().await;
        })
        .await;
    }
}
