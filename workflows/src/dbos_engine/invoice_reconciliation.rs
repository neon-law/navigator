//! Hourly recovery for missed Stripe invoice events: a payment, a send or a deleted draft that reached Stripe but
//! not Navigator shows within the hour (Waleed, 2026-12-07: a paid invoice stayed "sent" until refreshed by hand).

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Timelike, Utc};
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
    format!("{WORKFLOW}-{}", now.format("%Y-%m-%dT%H"))
}

/// Whether the hourly check runs: on unless the flag says `false`.
#[must_use]
pub fn enabled(flag: Option<&str>) -> bool {
    flag.is_none_or(|value| !value.trim().eq_ignore_ascii_case("false"))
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
                .and_hms_opt(now.hour(), 0, 0)
                .map(|hour| hour.and_utc() + chrono::TimeDelta::hours(1))
                .and_then(|next| (next - now).to_std().ok())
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
pub(super) mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn restarts_share_an_hourly_workflow_id() {
        let first = Utc.with_ymd_and_hms(2026, 11, 28, 0, 0, 0).unwrap();
        assert_eq!(
            workflow_id(first),
            workflow_id(first + chrono::TimeDelta::minutes(59))
        );
        assert_ne!(
            workflow_id(first),
            workflow_id(first + chrono::TimeDelta::hours(1))
        );
        assert!(enabled(None));
        assert!(enabled(Some("true")));
        assert!(!enabled(Some("false")));
        assert!(!enabled(Some(" FALSE ")));
        assert_eq!(
            ReconcileError.to_string(),
            "could not load invoices for Stripe reconciliation"
        );
    }

    #[derive(Default)]
    pub(in crate::dbos_engine) struct Listed {
        rows: Vec<(Uuid, Uuid)>,
        failing: Option<Uuid>,
        reject: bool,
    }

    #[async_trait::async_trait]
    impl Source for Listed {
        async fn invoices(&self) -> Result<Vec<(Uuid, Uuid)>, ReconcileError> {
            if self.reject {
                Err(ReconcileError)
            } else {
                Ok(self.rows.clone())
            }
        }

        async fn refresh(&self, _project: Uuid, invoice: Uuid) -> bool {
            Some(invoice) != self.failing
        }
    }

    fn unlaunched(source: Arc<dyn Source>) -> InvoiceReconciliation {
        let dbos = dbos::DBOS::new(super::super::config(
            "postgres://example.invalid/navigator",
            "invoice-reconciliation-test",
        ));
        register(&dbos, source).unwrap()
    }

    #[tokio::test]
    async fn a_cancelled_schedule_stops_after_an_unlaunched_start() {
        let workflow = unlaunched(Arc::new(Listed {
            rows: Vec::new(),
            failing: None,
            reject: false,
        }));
        let stop = dbos::CancellationToken::new();
        stop.cancel();
        schedule(workflow, stop).await;
    }

    #[tokio::test]
    async fn one_run_counts_a_refreshed_invoice_and_a_failed_refresh() {
        use sqlx::ConnectOptions;
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let project = Uuid::from_u128(3);
            let refreshed = Uuid::from_u128(4);
            let failed = Uuid::from_u128(5);
            let runtime = dbos::DBOS::new(super::super::config(url.as_str(), "invoice-counts"));
            let workflow = register(
                &runtime,
                Arc::new(Listed {
                    rows: vec![(project, refreshed), (project, failed)],
                    failing: Some(failed),
                    reject: false,
                }),
            )
            .unwrap();
            runtime.launch().await.unwrap();
            let report = workflow
                .run_with((), dbos::RunOptions::default())
                .await
                .unwrap();
            assert_eq!(report.refreshed, 1);
            assert_eq!(report.failed, 1);
            let stop = dbos::CancellationToken::new();
            stop.cancel();
            schedule(workflow, stop).await;
            runtime.shutdown().await;

            let runtime = dbos::DBOS::new(super::super::config(url.as_str(), "invoice-list-error"));
            let workflow = register(
                &runtime,
                Arc::new(Listed {
                    rows: Vec::new(),
                    failing: None,
                    reject: true,
                }),
            )
            .unwrap();
            runtime.launch().await.unwrap();
            let error = workflow
                .run_with((), dbos::RunOptions::default())
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("could not load invoices for Stripe reconciliation"),
                "{error}"
            );
            runtime.shutdown().await;
        })
        .await;
    }
}
