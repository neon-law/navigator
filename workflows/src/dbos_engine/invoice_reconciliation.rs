//! Nightly recovery for missed Stripe invoice events.

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use dbos::{CancellationToken, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const ENABLED_ENV: &str = "NAVIGATOR_DBOS_STRIPE_INVOICE_RECONCILIATION_ENABLED";
const WORKFLOW: &str = "StripeInvoiceReconciliation";

#[async_trait::async_trait]
pub trait Source: Send + Sync {
    async fn invoices(&self) -> Result<Vec<(Uuid, Uuid)>, ReconcileError>;
    async fn refresh(&self, project: Uuid, invoice: Uuid) -> bool;
}

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
#[error("could not load invoices for Stripe reconciliation")]
pub struct ReconcileError;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub refreshed: usize,
    pub failed: usize,
}

pub type InvoiceReconciliation = WorkflowRef<(), Report, ReconcileError>;

pub fn register(dbos: &DBOS, source: Arc<dyn Source>) -> dbos::Result<InvoiceReconciliation> {
    dbos.register_workflow(WORKFLOW, move |()| {
        let source = source.clone();
        async move {
            let queue = dbos::step("invoice-list", || {
                let source = source.clone();
                async move { source.invoices().await.map_err(dbos::Error::Application) }
            })
            .await?;
            let mut report = Report::default();
            for (project, invoice) in queue {
                let refreshed = dbos::step(&format!("invoice-{invoice}"), || {
                    let source = source.clone();
                    async move {
                        dbos::Result::<_, ReconcileError>::Ok(
                            source.refresh(project, invoice).await,
                        )
                    }
                })
                .await?;
                if refreshed {
                    report.refreshed += 1;
                } else {
                    report.failed += 1;
                }
            }
            tracing::info!(
                refreshed = report.refreshed,
                failed = report.failed,
                "Stripe invoice reconciliation"
            );
            Ok(report)
        }
    })
}

fn workflow_id(now: DateTime<Utc>) -> String {
    format!("{WORKFLOW}-{}", now.date_naive())
}

pub async fn schedule(workflow: InvoiceReconciliation, stop: CancellationToken) {
    loop {
        let now = Utc::now();
        let id = workflow_id(now);
        let started = workflow
            .start_with(
                (),
                dbos::StartOptions {
                    workflow_id: Some(&id),
                    ..dbos::StartOptions::default()
                },
            )
            .await;
        let wait = match started {
            Ok(_) => now
                .date_naive()
                .succ_opt()
                .and_then(|day| day.and_hms_opt(0, 0, 0))
                .and_then(|midnight| (midnight.and_utc() - now).to_std().ok())
                .unwrap_or(Duration::from_hours(1)),
            Err(error) => {
                tracing::warn!(%error, "Stripe invoice reconciliation could not start");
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
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn restarts_share_a_daily_workflow_id() {
        let first = Utc.with_ymd_and_hms(2026, 11, 28, 0, 0, 0).unwrap();
        assert_eq!(
            workflow_id(first),
            workflow_id(first + chrono::TimeDelta::hours(23))
        );
        assert_ne!(
            workflow_id(first),
            workflow_id(first + chrono::TimeDelta::days(1))
        );
    }
}
