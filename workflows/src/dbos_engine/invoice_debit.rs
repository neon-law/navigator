//! The state machine for bank debits clearing against Matter Invoices.
//!
//! A debit takes days to clear, longer than one release lives, and a DBOS run belongs to the executor and release
//! that started it. So the debit's state is a PostgreSQL row, and each fifteen-minute slot is a short run with one
//! step per clearing debit that moves it to cleared or failed once Stripe does. Two replicas join the same run, and
//! the next slot repeats a transition a lost pod never made. Journals carry identifiers and states only.

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use dbos::{CancellationToken, WorkflowHandle, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use store::invoice_debits::{ClearingDebit, DebitState};

const WORKFLOW: &str = "InvoiceDebit";
const SLOT_MINUTES: i64 = 15;

#[async_trait::async_trait]
pub trait Source: Send + Sync {
    async fn clearing(&self) -> Result<Vec<ClearingDebit>, DebitError>;
    /// Read the debit from Stripe, apply its transition, and return where it stands. `None` when it could not be
    /// read; the next slot tries again.
    async fn advance(&self, debit: &ClearingDebit) -> Option<DebitState>;
}

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
#[error("could not load clearing debits")]
pub struct DebitError;

/// How many debits one slot left in each state.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub clearing: usize,
    pub cleared: usize,
    pub failed: usize,
    pub unread: usize,
}

pub type InvoiceDebitWorkflow = WorkflowRef<(), Report, DebitError>;

pub fn register(dbos: &DBOS, source: Arc<dyn Source>) -> dbos::Result<InvoiceDebitWorkflow> {
    dbos.register_workflow(WORKFLOW, move |()| {
        let source = source.clone();
        async move {
            let debits = dbos::step("clearing-debits", || {
                let source = source.clone();
                async move { source.clearing().await.map_err(dbos::Error::Application) }
            })
            .await?;
            let mut report = Report::default();
            for debit in debits {
                let name = format!("debit-{}", debit.charge_id);
                let state = dbos::step(&name, || {
                    let (source, debit) = (source.clone(), debit.clone());
                    async move { dbos::Result::<_, DebitError>::Ok(source.advance(&debit).await) }
                })
                .await?;
                *match state {
                    Some(DebitState::Clearing) => &mut report.clearing,
                    Some(DebitState::Cleared) => &mut report.cleared,
                    Some(DebitState::Failed) => &mut report.failed,
                    None => &mut report.unread,
                } += 1;
            }
            tracing::info!(?report, "invoice debits");
            Ok(report)
        }
    })
}

fn slot(now: DateTime<Utc>) -> DateTime<Utc> {
    now.duration_trunc(TimeDelta::minutes(SLOT_MINUTES))
        .unwrap_or(now)
}

fn workflow_id(slot: DateTime<Utc>) -> String {
    format!("{WORKFLOW}-{}", slot.format("%Y-%m-%dT%H:%M"))
}

async fn fire(
    workflow: &InvoiceDebitWorkflow,
    slot: DateTime<Utc>,
) -> dbos::Result<WorkflowHandle<Report, DebitError>, DebitError> {
    let id = workflow_id(slot);
    let options = dbos::StartOptions {
        workflow_id: Some(&id),
        ..dbos::StartOptions::default()
    };
    workflow.start_with((), options).await
}

pub async fn schedule(workflow: InvoiceDebitWorkflow, stop: CancellationToken) {
    loop {
        let now = Utc::now();
        let current = slot(now);
        let wait = match fire(&workflow, current).await {
            Ok(_) => (current + TimeDelta::minutes(SLOT_MINUTES) - now)
                .to_std()
                .unwrap_or_default(),
            Err(error) => {
                tracing::warn!(%error, "invoice debit run could not start");
                Duration::from_mins(1)
            }
        };
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(wait) => {}
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::Mutex;
    use uuid::Uuid;

    /// Each debit answers with its scripted states in turn, then leaves the queue once settled.
    #[derive(Default)]
    pub(in crate::dbos_engine) struct Script {
        debits: Mutex<Vec<(ClearingDebit, Vec<Option<DebitState>>)>>,
        reject: bool,
    }

    impl Script {
        fn new(debits: &[(&str, &[Option<DebitState>])]) -> Self {
            let row = |(charge, states): &(&str, &[Option<DebitState>])| {
                let debit = ClearingDebit {
                    charge_id: (*charge).to_owned(),
                    project_id: Uuid::from_u128(1),
                    invoice_id: Uuid::from_u128(2),
                };
                (debit, states.iter().rev().copied().collect())
            };
            Self {
                debits: Mutex::new(debits.iter().map(row).collect()),
                reject: false,
            }
        }
    }

    #[async_trait::async_trait]
    impl Source for Script {
        async fn clearing(&self) -> Result<Vec<ClearingDebit>, DebitError> {
            if self.reject {
                return Err(DebitError);
            }
            let debits = self.debits.lock().unwrap();
            Ok(debits.iter().map(|(debit, _)| debit.clone()).collect())
        }

        async fn advance(&self, debit: &ClearingDebit) -> Option<DebitState> {
            let mut debits = self.debits.lock().unwrap();
            let at = debits.iter().position(|(row, _)| row == debit).unwrap();
            let state = debits[at].1.pop().unwrap();
            if matches!(state, Some(DebitState::Cleared | DebitState::Failed)) {
                debits.remove(at);
            }
            state
        }
    }

    #[tokio::test]
    async fn a_clearing_debit_is_carried_across_slots_until_it_clears_or_fails() {
        use sqlx::ConnectOptions;
        use DebitState::{Cleared, Clearing, Failed};
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let script = Arc::new(Script::new(&[
                ("py_paid", &[Some(Clearing), Some(Cleared)]),
                ("py_returned", &[None, Some(Failed)]),
            ]));
            let runtime = dbos::DBOS::new(super::super::config(url.as_str(), "invoice-debit"));
            let workflow = register(&runtime, script).unwrap();
            runtime.launch().await.unwrap();

            let first = Utc.with_ymd_and_hms(2026, 12, 26, 9, 15, 0).unwrap();
            let same = first + TimeDelta::seconds(899);
            let next = first + TimeDelta::minutes(15);
            let run = |at| {
                let workflow = &workflow;
                async move {
                    let handle = fire(workflow, slot(at)).await.unwrap();
                    handle.result().await.unwrap()
                }
            };
            let waiting = Report {
                clearing: 1,
                unread: 1,
                ..Report::default()
            };
            assert_eq!(run(first).await, waiting);
            // A second replica in the slot joins the run instead of advancing again.
            assert_eq!(run(same).await, waiting);
            let settled = Report {
                cleared: 1,
                failed: 1,
                ..Report::default()
            };
            assert_eq!(run(next).await, settled);
            assert_eq!(run(next + TimeDelta::minutes(15)).await, Report::default());

            let stop = CancellationToken::new();
            stop.cancel();
            schedule(workflow, stop).await;
            runtime.shutdown().await;

            let runtime = dbos::DBOS::new(super::super::config(url.as_str(), "invoice-debit-err"));
            let rejecting = Script {
                reject: true,
                ..Script::default()
            };
            let workflow = register(&runtime, Arc::new(rejecting)).unwrap();
            runtime.launch().await.unwrap();
            let error = workflow
                .run_with((), dbos::RunOptions::default())
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains(&DebitError.to_string()),
                "{error}"
            );
            runtime.shutdown().await;
        })
        .await;
    }
}
