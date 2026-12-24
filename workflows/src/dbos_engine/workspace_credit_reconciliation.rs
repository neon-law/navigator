//! `WorkspaceCreditReconciliation`: once a month, compare the previous
//! month's [Workspace Credit] completion debits with the GCP billing export's
//! Vertex AI partner-model (Anthropic) SKUs, the debits' trust cents with the
//! earned workspace draws, and each Project's balance with its unearned
//! workspace funds in the IOLTA mirror. Anything that does not reconcile goes
//! to the operations channel for the lawyer; nothing is corrected here.
//!
//! The workflow id names the month, so the daily schedule, executor replicas,
//! and restarts run each month once. A month is reconciled after the fifth of
//! the next, when the export has settled.
//!
//! [Workspace Credit]: ../../../docs/glossary/workspace-credit.md

use std::sync::Arc;
use std::time::Duration;

use billing::partner_model::{reconcile, Alert, Variance};
use chrono::{DateTime, Datelike, Months, NaiveDate, TimeDelta, Utc};
use dbos::{CancellationToken, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;
use store::postgres::PostgresDb;
use store::workspace_credit::MonthBook;

use super::SettingsError;
use crate::billing_digest::QueryConfig;

pub const WORKFLOW: &str = "WorkspaceCreditReconciliation";
pub const ENABLED_ENV: &str = "NAVIGATOR_DBOS_WORKSPACE_CREDIT_RECONCILIATION_ENABLED";
/// Days into a month before the previous month is reconciled.
const EXPORT_SETTLE_DAYS: i64 = 5;

pub type Reconciliation = WorkflowRef<NaiveDate, Report, ReconcileError>;

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
pub enum ReconcileError {
    #[error("Workspace Credit reconciliation could not read its sources")]
    Read,
    #[error("Workspace Credit reconciliation could not post its alert")]
    Notify,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The lines posted for the lawyer; empty when the month reconciled.
    pub alerts: Vec<String>,
}

/// Reads one month's alerts. Production reads PostgreSQL and `BigQuery`.
#[async_trait::async_trait]
pub trait Source: Send + Sync {
    async fn alerts(&self, month: NaiveDate) -> Result<Vec<String>, ReconcileError>;
}

/// The Workspace Credit book and, when configured, the billing export.
pub struct StoreSource {
    pub store: ApplicationStore,
    pub pg: PostgresDb,
    pub query: Option<QueryConfig>,
}

#[async_trait::async_trait]
impl Source for StoreSource {
    async fn alerts(&self, month: NaiveDate) -> Result<Vec<String>, ReconcileError> {
        let next = month + Months::new(1);
        let at = |day: NaiveDate| day.and_time(chrono::NaiveTime::MIN).and_utc();
        let book = store::workspace_credit::month_book(
            &self.store,
            &self.pg,
            &month.format("%Y-%m").to_string(),
            (at(month), at(next)),
        )
        .await
        .map_err(|error| {
            tracing::error!(%error, "Workspace Credit month book failed");
            ReconcileError::Read
        })?;
        let variance = match &self.query {
            Some(query) => Some(export_variance(query, month, &book).await?),
            None => None,
        };
        Ok(alerts(month, &book, variance.as_ref()))
    }
}

async fn export_variance(
    query: &QueryConfig,
    month: NaiveDate,
    book: &MonthBook,
) -> Result<Variance, ReconcileError> {
    let token = billing::adc_token_provider().await.map_err(|error| {
        tracing::error!(%error, "Workspace Credit reconciliation token failed");
        ReconcileError::Read
    })?;
    let client = billing::BillingClient::new(query.project.clone(), token);
    variance_from(&client, &query.tables, month, book).await
}

async fn variance_from(
    client: &billing::BillingClient,
    tables: &[String],
    month: NaiveDate,
    book: &MonthBook,
) -> Result<Variance, ReconcileError> {
    let mut skus = Vec::new();
    for table in tables {
        skus.extend(
            client
                .partner_model_month(table, &month.format("%Y%m").to_string())
                .await
                .map_err(|error| {
                    tracing::error!(%error, "Workspace Credit export query failed");
                    ReconcileError::Read
                })?,
        );
    }
    Ok(reconcile(book.completion_debit_micros, &skus))
}

/// The lines the lawyer reviews for `month`. Names Projects by id only.
#[must_use]
pub fn alerts(month: NaiveDate, book: &MonthBook, variance: Option<&Variance>) -> Vec<String> {
    let label = month.format("%Y-%m");
    let mut lines = Vec::new();
    match variance.and_then(|variance| variance.alert.as_ref().map(|alert| (variance, alert))) {
        Some((_, Alert::Currency(currencies))) => lines.push(format!(
            "Workspace Credit {label}: the billing export is in {}, not USD; compare by hand.",
            currencies.join(", ")
        )),
        Some((variance, Alert::Threshold)) => lines.push(format!(
            "Workspace Credit {label}: debited {} USD, the billing export shows {} USD (variance {}). \
             Add a dated rate row; never charge clients retroactively without review.",
            variance.charged, variance.billed, variance.variance
        )),
        None => {}
    }
    if book.debit_trust_cents != book.trust_draw_cents {
        lines.push(format!(
            "Workspace Credit {label}: debits drew {} cents from trust; the trust ledger holds {} cents of earned workspace draws.",
            book.debit_trust_cents, book.trust_draw_cents
        ));
    }
    for mismatch in &book.mismatches {
        lines.push(format!(
            "Workspace Credit: Project {} shows {} cents of credit and {} cents unearned in trust.",
            mismatch.project_id, mismatch.credit_cents, mismatch.trust_unearned_cents
        ));
    }
    lines
}

#[derive(Clone)]
pub struct Context {
    source: Arc<dyn Source>,
    notifier: Arc<dyn crate::Notifier>,
}

impl Context {
    #[must_use]
    pub fn new(source: Arc<dyn Source>, notifier: Arc<dyn crate::Notifier>) -> Self {
        Self { source, notifier }
    }

    /// Post alerts with the deployment's bot to
    /// [`crate::notify::OPS_CHANNEL_ENV`].
    ///
    /// # Errors
    ///
    /// [`SettingsError::Missing`] without the operations channel.
    pub fn from_lookup(
        source: Arc<dyn Source>,
        slack: Arc<dyn crate::SlackBot>,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, SettingsError> {
        let channel = super::required_channel(lookup, crate::notify::OPS_CHANNEL_ENV)?;
        Ok(Self::new(
            source,
            Arc::new(crate::notify::ChannelNotifier::new(slack, channel)),
        ))
    }
}

/// Whether this schedule is enabled. Only literal `true` opts in.
///
/// # Errors
///
/// A flag value that is neither true nor false.
pub fn enabled(lookup: impl Fn(&str) -> Option<String>) -> Result<bool, SettingsError> {
    crate::flags::flag_enabled(ENABLED_ENV, lookup(ENABLED_ENV).as_deref())
}

pub fn register(dbos: &DBOS, context: Context) -> dbos::Result<Reconciliation> {
    dbos.register_workflow(WORKFLOW, move |month: NaiveDate| {
        let context = context.clone();
        async move {
            let source = Arc::clone(&context.source);
            let alerts = dbos::step("read", move || {
                let source = Arc::clone(&source);
                async move { source.alerts(month).await.map_err(dbos::Error::Application) }
            })
            .await?;
            if !alerts.is_empty() {
                let notifier = Arc::clone(&context.notifier);
                let text = alerts.join("\n");
                dbos::step("alert", move || {
                    let (notifier, text) = (Arc::clone(&notifier), text.clone());
                    async move {
                        notifier
                            .notify(text)
                            .await
                            .map_err(|_| dbos::Error::Application(ReconcileError::Notify))
                    }
                })
                .await?;
            }
            dbos::Result::<_, ReconcileError>::Ok(Report { alerts })
        }
    })
}

/// The month due for reconciliation at `now`: the previous month once the
/// export has settled.
#[must_use]
pub fn due_month(now: DateTime<Utc>) -> NaiveDate {
    let settled = (now - TimeDelta::days(EXPORT_SETTLE_DAYS)).date_naive();
    settled.with_day(1).unwrap_or(settled) - Months::new(1)
}

fn workflow_id(month: NaiveDate) -> String {
    format!("{WORKFLOW}-{}", month.format("%Y-%m"))
}

pub async fn schedule(workflow: Reconciliation, stop: CancellationToken) {
    loop {
        let month = due_month(Utc::now());
        let id = workflow_id(month);
        let wait = match workflow
            .start_with(
                month,
                dbos::StartOptions {
                    workflow_id: Some(&id),
                    ..dbos::StartOptions::default()
                },
            )
            .await
        {
            Ok(_) => Duration::from_hours(24),
            Err(error) => {
                tracing::warn!(%error, "Workspace Credit reconciliation could not start");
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
    use store::workspace_credit::Mismatch;
    use uuid::Uuid;

    fn month() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 1).unwrap()
    }

    #[test]
    fn the_previous_month_is_due_after_the_export_settles() {
        let early = Utc.with_ymd_and_hms(2026, 12, 4, 12, 0, 0).unwrap();
        let settled = Utc.with_ymd_and_hms(2026, 12, 6, 0, 0, 0).unwrap();
        let january = Utc.with_ymd_and_hms(2027, 1, 31, 0, 0, 0).unwrap();
        assert_eq!(
            due_month(early),
            NaiveDate::from_ymd_opt(2026, 10, 1).unwrap()
        );
        assert_eq!(due_month(settled), month());
        assert_eq!(
            due_month(january),
            NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()
        );
        assert_eq!(
            workflow_id(month()),
            "WorkspaceCreditReconciliation-2026-11"
        );
        assert!(!enabled(|_| None).unwrap());
    }

    #[test]
    fn a_reconciled_month_is_quiet_and_every_difference_is_a_line() {
        let usd = |cost: &str| billing::partner_model::ExportSku {
            currency: "USD".into(),
            sku: "Claude Sonnet 5.5 Output Tokens".into(),
            cost: cost.parse().unwrap(),
        };
        let quiet = MonthBook {
            completion_debit_micros: 100_000_000,
            ..MonthBook::default()
        };
        let matched = reconcile(quiet.completion_debit_micros, &[usd("100")]);
        assert!(alerts(month(), &quiet, Some(&matched)).is_empty());
        assert!(alerts(month(), &quiet, None).is_empty());

        let project = Uuid::from_u128(7);
        let off = MonthBook {
            completion_debit_micros: 100_000_000,
            debit_trust_cents: 10_000,
            trust_draw_cents: 9_999,
            mismatches: vec![Mismatch {
                project_id: project,
                credit_cents: 998,
                trust_unearned_cents: 997,
            }],
            ..MonthBook::default()
        };
        let drifted = reconcile(off.completion_debit_micros, &[usd("98")]);
        let lines = alerts(month(), &off, Some(&drifted));
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].contains("variance 2"), "{lines:?}");
        assert!(lines[2].contains(&project.to_string()), "{lines:?}");
        let euros = billing::partner_model::ExportSku {
            currency: "EUR".into(),
            ..usd("100")
        };
        let foreign = reconcile(quiet.completion_debit_micros, &[euros]);
        assert!(alerts(month(), &quiet, Some(&foreign))[0].contains("EUR"));
    }

    struct Fixed(Result<Vec<String>, ()>);

    #[async_trait::async_trait]
    impl Source for Fixed {
        async fn alerts(&self, _month: NaiveDate) -> Result<Vec<String>, ReconcileError> {
            self.0.clone().map_err(|()| ReconcileError::Read)
        }
    }

    #[tokio::test]
    async fn a_month_with_differences_posts_them_once() {
        use sqlx::ConnectOptions;
        store::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let runtime = DBOS::new(super::super::config(url.as_str(), "workspace-credit"));
            let notifier = crate::CapturingNotifier::new();
            let workflow = register(
                &runtime,
                Context::new(
                    Arc::new(Fixed(Ok(vec!["a difference".into()]))),
                    Arc::new(notifier.clone()),
                ),
            )
            .unwrap();
            runtime.launch().await.unwrap();
            let report = workflow
                .run_with(month(), dbos::RunOptions::default())
                .await
                .unwrap();
            assert_eq!(report.alerts, vec!["a difference".to_owned()]);
            assert_eq!(notifier.captured(), vec!["a difference".to_owned()]);
            let stop = CancellationToken::new();
            stop.cancel();
            schedule(workflow, stop).await;
            runtime.shutdown().await;

            let runtime = DBOS::new(super::super::config(url.as_str(), "workspace-credit-error"));
            let workflow = register(
                &runtime,
                Context::new(
                    Arc::new(Fixed(Err(()))),
                    Arc::new(crate::CapturingNotifier::new()),
                ),
            )
            .unwrap();
            runtime.launch().await.unwrap();
            assert!(workflow
                .run_with(month(), dbos::RunOptions::default())
                .await
                .is_err());
            runtime.shutdown().await;
        })
        .await;
    }

    #[tokio::test]
    async fn an_empty_book_raises_nothing_and_alerts_need_the_ops_channel() {
        store::test_support::with_native_application_fixture(|store, pg| async move {
            let pool = pg.pool().clone();
            let source = StoreSource {
                store,
                pg,
                query: None,
            };
            assert!(source.alerts(month()).await.unwrap().is_empty());
            let source: Arc<dyn Source> = Arc::new(source);
            let slack = Arc::new(crate::CapturingSlackBot::new());
            assert!(Context::from_lookup(source.clone(), slack.clone(), |_| None).is_err());
            assert!(Context::from_lookup(source.clone(), slack, |key| {
                (key == crate::notify::OPS_CHANNEL_ENV).then(|| "C0OPS".to_string())
            })
            .is_ok());
            // A book that cannot be read is a failed read, never a quiet month.
            pool.close().await;
            assert!(matches!(
                source.alerts(month()).await,
                Err(ReconcileError::Read)
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn an_unlaunched_schedule_retries_its_start_until_the_token_stops_it() {
        let dbos = DBOS::new(super::super::config(
            "postgres://example.invalid/navigator",
            "workspace-credit-test",
        ));
        let workflow: Reconciliation =
            crate::dbos_engine::schedule_loop_tests::stub(&dbos, WORKFLOW);
        let stop = CancellationToken::new();
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), schedule(workflow, stop))
            .await
            .unwrap();
    }

    /// Every export table counts toward the month, and one that cannot be read
    /// fails the reconciliation instead of understating the bill.
    #[tokio::test]
    async fn the_variance_adds_every_export_table_and_refuses_an_unreadable_one() {
        use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};
        let client = |server: &MockServer| {
            billing::BillingClient::new(
                "example-project",
                Arc::new(billing::gcp_cost::StaticToken("synthetic".into())),
            )
            .with_base_url(server.uri())
        };
        let tables = ["p.ds.first".to_owned(), "p.ds.second".to_owned()];
        let book = MonthBook {
            completion_debit_micros: 100_000_000,
            ..MonthBook::default()
        };
        let export = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "jobComplete": true,
                "rows": [{ "f": [{ "v": "USD" }, { "v": "Claude Sonnet 5.5 Output Tokens" },
                                 { "v": "50.000000" }] }]
            })))
            .expect(2)
            .mount(&export)
            .await;
        let variance = variance_from(&client(&export), &tables, month(), &book)
            .await
            .unwrap();
        assert_eq!(variance.alert, None);

        let refused = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&refused)
            .await;
        assert!(matches!(
            variance_from(&client(&refused), &tables, month(), &book).await,
            Err(ReconcileError::Read)
        ));
    }

    /// The export is read as the runtime identity; without one the month is a
    /// failed read, never a quiet month.
    #[tokio::test]
    async fn a_configured_export_needs_a_google_identity() {
        store::test_support::with_native_application_fixture(|store, pg| async move {
            let source = StoreSource {
                store,
                pg,
                query: Some(QueryConfig {
                    tables: Vec::new(),
                    project: "example-project".into(),
                }),
            };
            crate::dbos_engine::tests::refuse_google_credentials();
            let logs = crate::test_logs::capture();
            assert!(matches!(
                source.alerts(month()).await,
                Err(ReconcileError::Read)
            ));
            assert!(logs.text().contains("reconciliation token failed"));
            std::env::set_var("BILLING_FAKE_TOKEN", "1");
            assert!(source.alerts(month()).await.unwrap().is_empty());
        })
        .await;
    }
}
